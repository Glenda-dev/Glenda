package khi

import (
	"math"
	"math/bits"
	"sync/atomic"
	"unsafe"
)

const (
	ControlEvent uint64 = 1 << iota
	DeviceEvent
	TimerEvent
	IPIEvent
	CatalogEvent
	StopEvent
	SlowEvent
	ChannelEvent
)

type Event struct {
	Stamp, Seq, Pending, Deadline, CatalogGen, CPUGen, Flags uint64
}

type cpuState struct {
	Event
	ipi, period, timerGen uint64
	starting              bool
}

// Event records are installed once in naturally aligned, coherent memory,
// writable only by the host. Atomic words avoid torn reads during publication.
func eventWords(p []byte) *[8]uint64 { return (*[8]uint64)(unsafe.Pointer(&p[0])) }

// ReadEvent makes one bounded attempt. Retry if the writer was active.
func ReadEvent(p []byte) (Event, bool) {
	if len(p) < 64 || uintptr(unsafe.Pointer(&p[0]))%8 != 0 {
		return Event{}, false
	}
	w := eventWords(p)
	stamp := atomic.LoadUint64(&w[0])
	if stamp == 0 || stamp%2 != 0 {
		return Event{}, false
	}
	e := Event{stamp, atomic.LoadUint64(&w[1]), atomic.LoadUint64(&w[2]), atomic.LoadUint64(&w[3]), atomic.LoadUint64(&w[4]), atomic.LoadUint64(&w[5]), atomic.LoadUint64(&w[6])}
	if atomic.LoadUint64(&w[7]) != 0 || atomic.LoadUint64(&w[0]) != stamp {
		return Event{}, false
	}
	return e, true
}

// Called under Host.mu. On exhaustion the instance cannot reenter.
func (h *Host) post(id uint64, mask uint64, wake bool) {
	c := &h.cpus[id]
	if c.Stamp >= math.MaxUint64-2 || wake && c.Seq == math.MaxUint64 {
		h.closed = true
		return
	}
	if wake {
		c.Seq++
	}
	c.Pending |= mask
	c.CatalogGen = h.boot.CatalogGen
	c.Stamp += 2
	w := eventWords(h.events[id*64:])
	atomic.StoreUint64(&w[0], c.Stamp-1)
	values := [7]uint64{c.Seq, c.Pending, c.Deadline, c.CatalogGen, c.CPUGen, c.Flags, 0}
	for i, v := range values {
		atomic.StoreUint64(&w[i+1], v)
	}
	atomic.StoreUint64(&w[0], c.Stamp)
	if wake {
		h.wakes |= 1 << id
	}
}

// Wakes transfers pending notification work to the carrier. The carrier
// must signal the local notification or the corresponding unicast SPI.
func (h *Host) Wakes() uint8 {
	h.mu.Lock()
	defer h.mu.Unlock()
	mask := h.wakes
	h.wakes = 0
	return mask
}

func (h *Host) ack(id, observed, mask, seen uint64) Result {
	c := &h.cpus[id]
	if mask > 255 || mask&ControlEvent == 0 && seen != 0 || mask&ControlEvent != 0 && (id != 0 || seen < h.seen || seen > h.used) {
		return result(Invalid)
	}
	if observed == c.Seq {
		if mask&ControlEvent != 0 {
			h.seen = seen
		}
		if mask&IPIEvent != 0 {
			c.ipi = 0
		}
		c.Pending &^= mask
		if id == 0 {
			if h.seen < h.ordinary {
				c.Pending |= ControlEvent
			}
			for _, d := range h.devices {
				if d.causes != 0 && d.state == active {
					c.Pending |= DeviceEvent
				}
			}
		}
		h.post(id, 0, false)
	}
	return result(OK, c.Seq, c.Pending)
}

func badDeadline(now, t uint64) bool { return t != math.MaxUint64 && t > now && t-now > math.MaxInt64 }

// Advance takes absolute instance ticks. Periods advance relative to the
// original deadline, coalescing missed ticks without multiplying on overflow.
func (h *Host) Advance(now uint64) Status {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.closed {
		return Closed
	}
	if now < h.now {
		return Invalid
	}
	h.now = now
	for i := range h.cpus {
		c := &h.cpus[i]
		if c.Flags != 1 || c.Deadline == math.MaxUint64 || now < c.Deadline {
			continue
		}
		next := uint64(math.MaxUint64)
		if c.period != 0 {
			delta := c.period - (now-c.Deadline)%c.period
			if delta < math.MaxUint64-now {
				next = now + delta
			}
		}
		c.Deadline = next
		h.post(uint64(i), TimerEvent, true)
	}
	return OK
}

func scale(value, mul, div uint64, ceil bool) (uint64, bool) {
	hi, lo := bits.Mul64(value, mul)
	if div == 0 || mul == 0 || hi >= div {
		return 0, false
	}
	q, r := bits.Div64(hi, lo, div)
	if ceil && r != 0 {
		if q == math.MaxUint64 {
			return 0, false
		}
		q++
	}
	return q, true
}

func HostedTicks(elapsedNS, hz uint64) (uint64, bool) { return scale(elapsedNS, hz, 1000000000, false) }
func HostedWaitNS(ticks, hz uint64) (uint64, bool)    { return scale(ticks, 1000000000, hz, true) }

const (
	Yield uint64 = 0xc6004700 + iota
	Idle
	Leave
	Notify
)

// Return describes a validated intent, never a resume or reset credential.
// Leave requires a policy decision. Notify only requests a queue recheck.
type Return struct {
	Function        uint64
	Args            [4]uint64
	CPU, Generation uint64
	Status          Status
}

// HardwareExit is for an authenticated reason-4 supervisor HVC #0 only.
func (h *Host) HardwareExit(cpu, gen uint64, regs [5]uint64) Return {
	return h.direct(Hardware, cpu, gen, regs)
}

// HostedReturn is for the registered trusted continuation, never a user SVC.
func (h *Host) HostedReturn(cpu, gen uint64, regs [5]uint64) Return {
	return h.direct(Hosted, cpu, gen, regs)
}

func (h *Host) direct(mode Backend, cpu, gen uint64, x [5]uint64) Return {
	h.mu.Lock()
	defer h.mu.Unlock()
	r := Return{Function: x[0], CPU: cpu, Generation: gen, Args: [4]uint64(x[1:])}
	switch {
	case mode != h.mode:
		r.Status = Unsupported
	case h.closed:
		r.Status = Closed
	case cpu >= uint64(len(h.cpus)) || h.cpus[cpu].Flags != 1 || h.cpus[cpu].CPUGen != gen:
		r.Status = Stale
	case x[0] == Yield:
		if r.Args != [4]uint64{} {
			r.Status = Invalid
		}
	case x[0] == Idle:
		if x[3]|x[4] != 0 || badDeadline(h.now, x[2]) {
			r.Status = Invalid
		}
	case x[0] == Leave:
		if x[1] < 1 || x[1] > 4 || x[3]|x[4] != 0 {
			r.Status = Invalid
		}
	case x[0] == Notify:
		if x[1] == 0 {
			if x[3] != 0 {
				r.Status = Invalid
			} else if x[2] != h.boot.Generation || x[4] != h.boot.Generation {
				r.Status = Stale
			}
		} else {
			r.Status = h.checkQueue(x[1], x[2], x[3], x[4])
		}
	default:
		r.Status = Unsupported
	}
	return r
}

// MaySleep must be checked after registering with the original local
// notification sequence. Recall and host deadlines bypass virtual masking.
func (h *Host) MaySleep(r Return, unmasked uint64, recalled bool) bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.closed || recalled || r.Status != OK || r.Function != Idle || r.CPU >= uint64(len(h.cpus)) {
		return false
	}
	c := h.cpus[r.CPU]
	return c.Flags == 1 && c.CPUGen == r.Generation && c.Seq == r.Args[0] && c.Pending&(unmasked|StopEvent) == 0 && r.Args[1] > h.now && !badDeadline(h.now, r.Args[1])
}

// Recall remains usable independently of the control ring.
func (h *Host) Recall() {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.closed = true
	for i := range h.cpus {
		if h.cpus[i].Flags&1 != 0 {
			h.cpus[i].Flags |= 2
			h.post(uint64(i), StopEvent, true)
		}
	}
}
