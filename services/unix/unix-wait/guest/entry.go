// Package guest implements level-triggered Unix waits over resident providers.
package guest

import (
	"math/bits"
	"unsafe"
)

const (
	files           = 9
	clock           = 14
	event           = 21
	recheckInterval = 1000000
)

type page [512]uint64
type request struct {
	generation, deadline, probe         uint64
	active, watching, timed, won, armed bool
}

var requests [65]request

func (p *page) invoke(service, op, a, b, c, d uint64) int64 {
	return int64(call(p[0], service, op, a, b, c, d))
}
func (p *page) now() int64 { return p.invoke(clock, 1, 1, 0, 0, 0) }
func (p *page) begin(slot, deadline uint64) int64 {
	r := &requests[slot]
	if r.active {
		return -16
	}
	if r.generation == 1<<63-1 {
		return -75
	}
	gen := r.generation + 1
	if rc := p.invoke(event, 1, slot, gen, 0, 0); rc < 0 {
		return rc
	}
	*r = request{generation: gen, deadline: deadline, active: true}
	return int64(gen)
}

func (p *page) cancel(slot uint64, r *request) int64 {
	if r.timed {
		if rc := p.invoke(clock, 3, slot, r.generation, 0, 0); rc < 0 {
			return rc
		}
		r.timed = false
	}
	rc := p.invoke(event, 5, slot, r.generation, 0, 0)
	if rc >= 0 {
		r.active = false
	}
	return rc
}

func (p *page) watch(slot uint64, r *request, fd, mask, mode uint64) int64 {
	// Mode 2 carries the requested transfer size above the Linux event
	// bits. The low 30 bits fit the largest atomic pipe write.
	if mode > 2 || mode < 2 && mask > 65535 || mode == 2 && (mask>>16 == 0 || mask>>16 > 4096 || mask&65535 != 1 && mask&65535 != 4) {
		return -22
	}
	ready := p.invoke(files, 21, fd, mask, 0, 0)
	if ready < 0 {
		return ready
	}
	if mode == 1 {
		if ready&32 != 0 {
			return -9
		}
		ready &= int64(mask)
	}
	if ready != 0 {
		return ready
	}
	key := p[8]
	if key == 0 {
		return -9
	}
	// Only the low half is event interest. The descriptor in the high
	// half is an index hint and never authorizes access by itself.
	rc := p.invoke(event, 2, slot, r.generation, key, fd<<32|mode<<30|mask)
	if rc == 0 {
		r.watching = true
	}
	return rc
}

func (p *page) check(slot uint64, r *request, now uint64) int64 {
	// Most armed waits need no provider call at this instant.
	expired := r.timed && now >= r.deadline
	if !expired && (!r.watching || now < r.probe) {
		return 0
	}
	return p.checkDue(slot, r, now, expired)
}

func (p *page) checkDue(slot uint64, r *request, now uint64, expired bool) int64 {
	// When both are due, readiness still takes precedence over timeout.
	if r.watching {
		for i := uint64(0); ; i++ {
			rc := p.invoke(event, 3, slot, r.generation, i, 0)
			if rc != 0 {
				return rc
			}
			key, interest, count := p[8], p[9], p[10]
			if key == 0 {
				return -116
			}
			mask := interest & ((1 << 30) - 1)
			ready := p.invoke(files, 21, interest>>32, mask, slot, key)
			if ready < 0 {
				return ready
			}
			if interest&(1<<30) != 0 {
				ready &= int64(mask | 32)
			}
			if ready != 0 {
				return p.invoke(event, 4, slot, r.generation, key, i)
			}
			if i+1 >= count {
				break
			}
		}
		r.probe = now + recheckInterval
	}
	if expired {
		rc := p.invoke(clock, 4, slot, r.generation, 0, 0)
		if rc <= 0 {
			return rc
		}
		r.timed = false
		return p.invoke(event, 4, slot, r.generation, 0, 0)
	}
	return 0
}

func earlier(x, y uint64) uint64 {
	if x == 0 || y != 0 && y < x {
		return y
	}
	return x
}

func (p *page) filter(mask, changed uint64) int64 {
	ns := p.now()
	if ns < 0 {
		return ns
	}
	var next uint64
	// Iterate the input separately: ready slots must stay in the result.
	for left := mask; left != 0; left &= left - 1 {
		slot := uint64(bits.TrailingZeros64(left)) + 1
		bit := left & -left
		r := &requests[slot]
		if !r.active || !r.armed {
			continue
		}
		if r.watching && changed&bit != 0 {
			r.probe = 0
		}
		// A provider error must also let the caller resume to report it.
		if r.won || p.check(slot, r, uint64(ns)) != 0 {
			r.won = true
			continue
		}
		mask &^= bit
		next = earlier(next, earlier(r.deadline, r.probe))
	}
	p[8], p[9], p[10] = mask, next, uint64(ns)
	return 0
}

func (p *page) dispatch(op uint64) int64 {
	slot, gen, a, b, c := p[21], p[4], p[5], p[6], p[7]
	if slot == 0 || slot >= uint64(len(requests)) {
		return -22
	}
	switch op {
	case 1:
		deadline := gen
		if a != 0 {
			if a > 2 {
				return -22
			}
			rc := p.invoke(clock, 1, 2-a, gen, a, 0)
			if rc < 0 {
				return rc
			}
			deadline = p[8]
			if deadline == 0 {
				return 0
			}
		}
		rc := p.begin(slot, deadline)
		p[8] = deadline
		return rc
	case 4:
		return p.filter(gen, a)
	}
	r := &requests[slot]
	// Snapshot queries have no ticket. Keep them separate from watch:
	// neither a stale ticket nor a live registration can enter this path.
	if op == 5 && c == 3 {
		if gen != 0 || r.active {
			return -116
		}
		if b > 65535 {
			return -22
		}
		return p.invoke(files, 21, a, b, 0, 0)
	}
	if !r.active || r.generation != gen {
		return -116
	}
	switch op {
	case 2:
		if r.armed {
			return -16
		}
		r.armed = true
		if r.deadline != 0 {
			rc := p.invoke(clock, 2, slot, gen, r.deadline, 0)
			if rc < 0 {
				return rc
			}
			r.timed = true
		}
		now := p.now()
		if now < 0 {
			return now
		}
		rc := p.check(slot, r, uint64(now))
		r.won = rc != 0
		return rc
	case 3:
		return p.cancel(slot, r)
	case 5:
		if r.armed {
			return -16
		}
		return p.watch(slot, r, a, b, c)
	}
	return -38
}

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	return uint64((*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg))).dispatch(op))
}
