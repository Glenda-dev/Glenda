package khi

import (
	"math"
	"sync"
	"unsafe"
)

// Host owns one instance. The carrier authorizes the instance and maps its
// pages before construction. All decisions under mu are bounded. Slow effects
// are claimed and settled separately without holding a lock across a call.
type Host struct {
	mu                                  sync.Mutex
	mode                                Backend
	boot                                Boot
	cpus                                []cpuState
	events                              []byte
	wakes                               uint8
	now, selected, used, ordinary, seen uint64
	closed                              bool
	ring                                *Ring
	records                             []record
	lastID                              uint64
	devices                             []*device
}

func NewHost(mode Backend, b Boot, events []byte) (*Host, error) {
	if err := b.validate(mode); err != nil {
		return nil, err
	}
	if len(events) < len(b.Affinity)*64 || uintptr(unsafe.Pointer(&events[0]))%8 != 0 {
		return nil, ErrBoot
	}
	for _, v := range events {
		if v != 0 {
			return nil, ErrBoot
		}
	}
	b.Affinity = append([]uint64(nil), b.Affinity...)
	b.Regions = append([]Region(nil), b.Regions...)
	h := &Host{mode: mode, boot: b, events: events, cpus: make([]cpuState, len(b.Affinity)), records: make([]record, b.Depth)}
	for i := range h.cpus {
		c := &h.cpus[i]
		c.CPUGen = 1
		c.Seq = 1
		c.Deadline = math.MaxUint64
		if i == 0 {
			c.Flags = 1
		}
		h.post(uint64(i), 0, false)
	}
	return h, nil
}

// Drain consumes at most 16 commands. Requeue when more is true. No device
// work, blocking operation, or notification occurs while the cursor is held.
func (h *Host) Drain(q *Ring, budget int) (more bool, status Status) {
	if q == nil || budget <= 0 {
		return false, Invalid
	}
	for i := 0; i < min(16, budget); i++ {
		h.mu.Lock()
		if h.closed {
			h.mu.Unlock()
			return false, Closed
		}
		if q.mode != h.mode || q.instance != h.boot.Instance || q.gen != h.boot.Generation || q.n != h.boot.Depth || q.pool != h.boot.Pool || q.layout != h.boot.reserved() || h.ring != nil && h.ring != q {
			h.mu.Unlock()
			return false, Denied
		}
		h.ring = q
		w, s := q.Take()
		if s == Again {
			h.mu.Unlock()
			break
		}
		if s != OK || w.req.Seq != h.used+1 {
			h.closed = true
			h.mu.Unlock()
			return false, Closed
		}
		r := h.execute(w.req)
		if q.Complete(w, r) != OK {
			h.closed = true
			h.mu.Unlock()
			return false, Closed
		}
		h.used++
		var mask uint64
		if w.req.Op != EventAck && w.req.Op != Poll && w.req.Op != Forget {
			h.ordinary = h.used
			mask = ControlEvent
		}
		h.post(0, mask, true)
		h.mu.Unlock()
	}
	n, s := q.Ready()
	if s == Closed {
		h.Recall()
	}
	return n > 0, s
}

func (h *Host) execute(r Request) Result {
	if r.Flags != 0 {
		return result(Invalid)
	}
	if r.Op < Accept || r.Op > Irq {
		return result(Unsupported)
	}
	counts := [...]uint8{0, 1, 2, 1, 1, 4, 1, 2, 3, 2, 1, 2, 1, 1, 1, 1, 4, 1, 3}
	for _, v := range r.P[counts[r.Op]:] {
		if v != 0 {
			return result(Invalid)
		}
	}
	if r.Op != Accept && h.selected == 0 {
		return result(Denied)
	}
	a, b, c := r.P[0], r.P[1], r.P[2]
	switch r.Op {
	case Accept, DeviceNext:
		if r.Target != h.boot.Instance {
			return result(Denied)
		}
		if r.Gen != h.boot.Generation {
			return result(Stale)
		}
		if r.Op == Accept {
			if h.selected != 0 || r.Seq != 1 {
				return result(Denied)
			}
			if a&^(known&h.boot.Offered) != 0 || h.boot.Required&^a != 0 {
				return result(Unsupported)
			}
			h.selected = a
			return result(OK, a)
		}
		if a != h.boot.CatalogGen {
			return result(Stale)
		}
		for _, d := range h.devices {
			if d.id > b && d.state != removed && h.selected&d.required() == d.required() {
				return result(OK, d.id, d.gen, d.Type, d.Transport, d.Queues, d.Advertised)
			}
		}
		return result(OK)
	case EventAck, Timer, Ipi, CpuStart:
		if r.Target >= uint64(len(h.cpus)) {
			return result(Invalid)
		}
		cpu := &h.cpus[r.Target]
		if r.Gen != cpu.CPUGen {
			return result(Stale)
		}
		if r.Op == CpuStart {
			if h.selected&256 == 0 {
				return result(Unsupported)
			}
			if r.Target == 0 || cpu.Flags != 0 || cpu.starting {
				return result(Busy)
			}
			if a%4 != 0 || !h.boot.contains(span{a, 4}, 6, 4) {
				return result(Denied)
			}
			if cpu.CPUGen == math.MaxUint64 {
				return result(NoResource)
			}
			res := h.reserve(r)
			cpu.starting = res.Status == Pending
			return res
		}
		if cpu.Flags != 1 {
			return result(Closed)
		}
		switch r.Op {
		case EventAck:
			return h.ack(r.Target, a, b, c)
		case Ipi:
			if a != 0 {
				cpu.ipi |= a
				h.post(r.Target, IPIEvent, true)
			}
			return result(OK, cpu.ipi, cpu.Seq)
		case Timer:
			if badDeadline(h.now, a) || b > math.MaxInt64 {
				return result(Invalid)
			}
			if cpu.timerGen == math.MaxUint64 {
				return result(NoResource)
			}
			cpu.timerGen++
			cpu.Deadline = a
			cpu.period = b
			if a == 0 {
				cpu.Deadline = math.MaxUint64
			}
			h.post(r.Target, 0, false)
			return result(OK, cpu.timerGen)
		}
	case Poll, Cancel, Forget:
		if r.Gen != h.boot.Generation {
			return result(Stale)
		}
		rec := h.lookup(r.Target)
		if rec == nil || rec.Request.Seq != a {
			return result(Stale)
		}
		switch r.Op {
		case Cancel:
			if !rec.done {
				rec.CancelRequested = true
			}
			return result(OK)
		case Forget:
			if !rec.done {
				return result(Busy)
			}
			*rec = record{}
			return result(OK)
		}
		if !rec.done {
			return result(Pending, rec.ID)
		}
		return rec.final
	}
	return h.deviceCommand(r)
}

// Job identifies host work within one instance. The request is a private
// copy. CPU entry arguments are valid only for CpuStart.
type Job struct {
	ID              uint64
	Request         Request
	EntryArgs       [4]uint64
	CancelRequested bool
}
type record struct {
	Job
	claimed, done bool
	final         Result
}

func (h *Host) reserve(req Request) Result {
	if h.lastID == math.MaxUint64 {
		return result(NoResource)
	}
	for i := range h.records {
		r := &h.records[i]
		if r.ID != 0 {
			continue
		}
		h.lastID++
		r.ID = h.lastID
		r.Request = req
		if req.Op == CpuStart {
			r.EntryArgs = [4]uint64{h.boot.Self, h.boot.Size(), req.Target, req.P[1]}
		}
		return result(Pending, r.ID)
	}
	return result(NoResource)
}

func (h *Host) lookup(id uint64) *record {
	if id == 0 {
		return nil
	}
	for i := range h.records {
		if h.records[i].ID == id {
			return &h.records[i]
		}
	}
	return nil
}

// Claim transfers exactly one operation to its authorized host worker.
// The worker rechecks backing authority before committing an effect.
func (h *Host) Claim() (Job, bool) {
	h.mu.Lock()
	defer h.mu.Unlock()
	for i := range h.records {
		r := &h.records[i]
		if r.ID != 0 && !r.claimed {
			r.claimed = true
			r.CancelRequested = r.CancelRequested || h.closed
			return r.Job, true
		}
	}
	return Job{}, false
}

func (h *Host) CancellationRequested(id uint64) bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	r := h.lookup(id)
	return h.closed || r == nil || r.CancelRequested
}

// Settle requires the worker's actual launch or drain outcome. A cancellation
// request alone does not prove cancellation. Unknown retains cleanup duties.
func (h *Host) Settle(id uint64, s Status) Status {
	h.mu.Lock()
	defer h.mu.Unlock()
	r := h.lookup(id)
	if r == nil || !r.claimed || r.done {
		return Stale
	}
	if s > OK || s < Isolated {
		return Invalid
	}
	req := r.Request
	r.done = true
	r.final = result(s)
	if req.Op == CpuStart {
		cpu := &h.cpus[req.Target]
		cpu.starting = false
		if s == OK {
			cpu.CPUGen++
			cpu.Flags = 1
			if h.closed {
				cpu.Flags |= 2
				cpu.Pending |= StopEvent
			}
			h.post(req.Target, 0, true)
			r.final = result(OK, cpu.CPUGen)
		} else if s == Unknown || s == Isolated {
			cpu.Flags = 2
		}
	} else {
		r.final = h.finishDrain(req, s)
	}
	h.post(0, SlowEvent, true)
	return OK
}
