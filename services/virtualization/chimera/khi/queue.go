package khi

import (
	"sync"
	"sync/atomic"
	"unsafe"
)

type Status int64

const (
	OK          Status = 0
	Pending     Status = 1
	Unsupported Status = -1
	Invalid     Status = -2
	Denied      Status = -3
	Stale       Status = -4
	Busy        Status = -5
	NoResource  Status = -6
	Again       Status = -7
	Closed      Status = -8
	Unknown     Status = -9
	Fault       Status = -10
	Cancelled   Status = -11
	Isolated    Status = -12
)

type Op uint32

const (
	Accept Op = iota + 1
	DeviceNext
	DeviceInfo
	Features
	QueueSet
	DeviceState
	DeviceAck
	EventAck
	Timer
	Ipi
	CpuStart
	Poll
	Cancel
	Forget
	RegionQuery
	DmaMap
	DmaUnmap
	Irq
)

type Request struct {
	Op               Op
	Flags            uint32
	Seq, Target, Gen uint64
	P                [4]uint64
}

type Result struct {
	Status Status
	R      [6]uint64
}

func result(s Status, words ...uint64) Result {
	r := Result{Status: s}
	copy(r.R[:], words)
	return r
}

type Response struct {
	Seq uint64
	Result
}

// Pages are independently authorized, pinned, zeroed mappings from the host
// installer. Only the guest writes Desc and Avail. Only the host writes Used.
// Pool ownership alternates by descriptor pair until the guest reaps used.
type Pages struct{ Desc, Avail, Used, Pool []byte }

// The first word combines zero flags and the u16 cursor. KHI machines are
// little endian. The caller pins these aligned mappings through drain.
func header(p []byte) *uint32 { return (*uint32)(unsafe.Pointer(&p[0])) }

type Ring struct {
	mode          Backend
	instance, gen uint64
	layout        [7]span
	pages         Pages
	pool          uint64
	n             uint16
	// The host lock never covers execution of a command.
	host             sync.Mutex
	taken, completed uint16
	active           uint16
	lastSeq          uint64
	inflight         []uint64
	sealed           bool

	guest             sync.Mutex
	published, reaped uint16
	issued            uint64
	slots             []uint64
	broken            bool
}

// NewRing binds the four distinct ranges verified by the installer. Bind
// before admitting either producer. No shared bytes are used as pointers.
func NewRing(mode Backend, b Boot, p Pages) (*Ring, error) {
	if err := b.validate(mode); err != nil {
		return nil, err
	}
	n := int(b.Depth)
	sizes := [4]int{16 * n, 4 + 2*n, 4 + 8*n, 64 * n}
	var ranges [4]span
	for i, data := range [][]byte{p.Desc, p.Avail, p.Used, p.Pool} {
		if len(data) < sizes[i] {
			return nil, ErrBoot
		}
		s := span{uint64(uintptr(unsafe.Pointer(&data[0]))), uint64(len(data))}
		if s.base%4 != 0 {
			return nil, ErrBoot
		}
		for _, prev := range ranges[:i] {
			if s.intersects(prev) {
				return nil, ErrBoot
			}
		}
		ranges[i] = s
		for _, v := range data {
			if v != 0 {
				return nil, ErrBoot
			}
		}
	}
	return &Ring{mode: mode, instance: b.Instance, gen: b.Generation, layout: b.reserved(), pages: p, n: b.Depth, pool: b.Pool, inflight: make([]uint64, n/2), slots: make([]uint64, n/2)}, nil
}

func pair(addr uint64, head uint16) [32]byte {
	var d [32]byte
	putWords(d[:], addr, 64|1<<32|uint64(head+1)<<48, addr+64, 64|2<<32)
	return d
}

// Publish serializes number assignment and release. The caller rings the
// doorbell after return. Again requires reaping before retrying.
func (q *Ring) Publish(r Request) (uint64, Status) {
	q.guest.Lock()
	defer q.guest.Unlock()
	if q.broken || q.issued == ^uint64(0) {
		return 0, Closed
	}
	for i, seq := range q.slots {
		if seq != 0 {
			continue
		}
		q.issued++
		q.slots[i] = q.issued
		head := uint16(2 * i)
		d := pair(q.pool+uint64(128*i), head)
		copy(q.pages.Desc[32*i:], d[:])
		putWords(q.pages.Pool[128*i:], uint64(r.Op)|uint64(r.Flags)<<32, q.issued, r.Target, r.Gen, r.P[0], r.P[1], r.P[2], r.P[3])
		le.PutUint16(q.pages.Avail[4+2*int(q.published%q.n):], head)
		q.published++
		atomic.StoreUint32(header(q.pages.Avail), uint32(q.published)<<16)
		return q.issued, OK
	}
	return 0, Again
}

// Reap returns one response and releases just its descriptor pair.
func (q *Ring) Reap() (Response, Status) {
	q.guest.Lock()
	defer q.guest.Unlock()
	v := atomic.LoadUint32(header(q.pages.Used))
	count := uint16(v>>16) - q.reaped
	if q.broken || uint16(v) != 0 || count > q.published-q.reaped {
		q.broken = true
		return Response{}, Closed
	}
	if count == 0 {
		return Response{}, Again
	}
	entry := le.Uint64(q.pages.Used[4+8*int(q.reaped%q.n):])
	head := uint32(entry)
	if head >= uint32(q.n) || head%2 != 0 || entry>>32 != 64 {
		q.broken = true
		return Response{}, Closed
	}
	p := q.pages.Pool[int(head)*64+64:]
	r := Response{Seq: le.Uint64(p)}
	r.Status = Status(le.Uint64(p[8:]))
	for i := range r.R {
		r.R[i] = le.Uint64(p[16+i*8:])
	}
	if r.Seq == 0 || q.slots[head/2] != r.Seq || r.Status < Isolated || r.Status > Pending || (r.Status < 0 && r.R != [6]uint64{}) || (r.Status == Pending && r.R[0] == 0) {
		q.broken = true
		return Response{}, Closed
	}
	q.slots[head/2] = 0
	q.reaped++
	return r, OK
}

// Work retains a bounded private snapshot and an opaque completion identity.
type Work struct {
	ring *Ring
	head uint16
	req  Request
}

func (w Work) Request() Request { return w.req }

func (q *Ring) available() (uint16, Status) {
	v := atomic.LoadUint32(header(q.pages.Avail))
	n := uint16(v>>16) - q.taken
	if q.sealed || uint16(v) != 0 || n > q.n/2-q.active {
		q.sealed = true
		return 0, Closed
	}
	return n, OK
}

// Ready rechecks the producer at handoff. A positive result requires a
// continuation even when no further notifications arrive.
func (q *Ring) Ready() (uint16, Status) {
	q.host.Lock()
	defer q.host.Unlock()
	return q.available()
}

func (q *Ring) Take() (Work, Status) {
	q.host.Lock()
	defer q.host.Unlock()
	n, status := q.available()
	if status != OK {
		return Work{}, status
	}
	if n == 0 {
		return Work{}, Again
	}
	head := le.Uint16(q.pages.Avail[4+2*int(q.taken%q.n):])
	if head >= q.n || head%2 != 0 || q.inflight[head/2] != 0 {
		q.sealed = true
		return Work{}, Closed
	}
	off := int(head) * 64
	d := [32]byte(q.pages.Desc[int(head)*16:])
	if d != pair(q.pool+uint64(off), head) {
		q.sealed = true
		return Work{}, Closed
	}
	p := [64]byte(q.pages.Pool[off:])
	r := Request{Op: Op(le.Uint32(p[:])), Flags: le.Uint32(p[4:]), Seq: le.Uint64(p[8:]), Target: le.Uint64(p[16:]), Gen: le.Uint64(p[24:])}
	for i := range r.P {
		r.P[i] = le.Uint64(p[32+8*i:])
	}
	if r.Seq == 0 || r.Seq != q.lastSeq+1 {
		q.sealed = true
		return Work{}, Closed
	}
	q.lastSeq = r.Seq
	q.inflight[head/2] = r.Seq
	q.active++
	q.taken++
	return Work{q, head, r}, OK
}

// Complete never rereads a descriptor or request. Slow jobs may retain only
// the private request, never a chain after publishing Pending.
func (q *Ring) Complete(w Work, r Result) Status {
	q.host.Lock()
	defer q.host.Unlock()
	if q.sealed {
		return Closed
	}
	if w.ring != q || q.inflight[w.head/2] != w.req.Seq {
		return Stale
	}
	if r.Status < Isolated || r.Status > Pending || r.Status < 0 && r.R != [6]uint64{} || r.Status == Pending && r.R[0] == 0 {
		return Invalid
	}
	p := q.pages.Pool[int(w.head)*64+64:]
	putWords(p, w.req.Seq, uint64(r.Status))
	putWords(p[16:], r.R[:]...)
	le.PutUint64(q.pages.Used[4+8*int(q.completed%q.n):], uint64(w.head)|64<<32)
	q.inflight[w.head/2] = 0
	q.active--
	q.completed++
	atomic.StoreUint32(header(q.pages.Used), uint32(q.completed)<<16)
	return OK
}
