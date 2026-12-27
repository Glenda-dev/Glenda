//go:build glendaguest

package guest

import "math/bits"

func (p *page) duration(ptr uint64, unit uint64) int64 {
	if p.copyin(ptr, 0, 16) < 0 {
		return -14
	}
	sec, fraction := p.word(0), p.word(8)
	if sec > 9223372035 || fraction >= unit {
		return -22
	}
	return int64(sec*1000000000 + fraction*(1000000000/unit))
}
func (p *page) timespec(ptr, nanos uint64) int64 {
	p.set(0, nanos/1000000000)
	p.set(8, nanos%1000000000)
	return p.copyout(ptr, 0, 16)
}
func (p *page) timeout(t *task, ptr uint64) int64 {
	if t.deadline != 0 || ptr == 0 {
		return 0
	}
	ns := p.duration(ptr, 1000000000)
	if ns < 0 {
		return ns
	}
	t.deadline = p.now() + uint64(ns)
	return 0
}

var registrations [65]uint64
var waiting, changedIO uint64

// Coalesce local producer activity until the next scheduling boundary.
// Only registrations already present at publication need an early probe.
func notifyIO(n uint64) {
	switch n {
	case 5, 6, 7, 14, 15, 16, 28, 33, 34, 35, 36, 37, 38, 45, 46, 47, 52, 53, 54, 55, 67, 69, 88, 276, 285, 437:
		// Namespace changes, attribute updates and watch removal may enqueue inotify events.
		changedIO |= waiting
	case 215, 222, 226, 426, 436, 2, 24, 25, 29, 56, 57, 58, 63, 64, 65, 66, 68, 70, 71, 74, 76, 129, 130, 131, 286, 287, 202, 203, 206, 207, 210, 211, 212, 221, 242, 243, 269:
		changedIO |= waiting
	}
}

func (p *page) beginWait(t *task, mode uint64) int64 {
	if rc := p.cancelWait(); rc < 0 {
		return rc
	}
	g := p.call(12, 1, t.deadline, mode, 0, 0)
	if g <= 0 {
		return g
	}
	t.deadline = p[8]
	registrations[p[21]] = uint64(g)
	waiting |= uint64(1) << (p[21] - 1)
	return 0
}
func (p *page) cancelWait() int64 {
	if rc := p.withdrawWait(); rc < 0 {
		return rc
	}
	return 0
}

// Return zero only for an exact live ticket withdrawn before an event won.
// An absent or stale registration is benign cleanup but cannot certify a
// timed continuation. Nonzero provider winners likewise require a retry.
func (p *page) withdrawWait() int64 {
	slot := p[21]
	if registrations[slot] != 0 {
		rc := p.call(12, 3, registrations[slot], 0, 0, 0)
		if rc < 0 && rc != -116 {
			return rc
		}
		registrations[slot] = 0
		waiting &^= uint64(1) << (slot - 1)
		changedIO &^= uint64(1) << (slot - 1)
		if rc != -116 {
			return rc
		}
	}
	return 1
}
func (p *page) finishWait(t *task, result int64) int64 {
	if result == 0 {
		rc := p.call(12, 2, registrations[p[21]], 0, 0, 0)
		// A level change between observe and arm requires a fresh copy
		// of the ready sets before returning to userspace.
		if rc == 0 || rc == 1 {
			t.blocked = true
			return -11
		}
		if rc < 0 {
			result = rc
		}
	}
	if rc := p.cancelWait(); rc < 0 {
		return rc
	}
	return result
}

func (p *page) abandonWait(t *task) {
	p.cancelWait()
	p.removeFutex(uint64(1) << (p[21] - 1))
	t.awoken, t.futexShared, t.futexAddr, t.futexMask = false, false, 0, 0
	if t.fifoPending {
		p.files(1, 0, 1<<62, 0, 0)
		t.fifoPending = false
	}
	if t.blocked && (t.waitnr == 63 || t.waitnr == 65 || t.waitnr == 286) {
		p.call(10, 5, 1, 0, 0, 0)
	}
}
func (p *page) interruptWait(t *task) {
	if t.waitnr == 98 {
		t.futexAddr = 0
		t.awoken = false
	}
	p.abandonWait(t)
	if t.deadline == 0 {
		return
	}
	i := p.argreg()
	var dest uint64
	if p[1] == 62 {
		switch t.waitnr {
		case 101:
			dest = p[xSI]
		case 115:
			if p[xSI] == 0 {
				dest = p[x10]
			}
		case 72:
			dest = p[x8]
		case 73:
			dest = p[xDX]
		case x86Legacy + 23:
			if p[x8] != 0 {
				p.x86Remaining(t, p[x8])
			}
		}
		if dest != 0 {
			p.remaining(t, dest)
		}
		return
	}
	switch t.waitnr {
	case 101:
		dest = p[i+1]
	case 115:
		if p[i+1] == 0 {
			dest = p[i+3]
		}
	case 72:
		dest = p[i+4]
	case 73:
		dest = p[i+2]
	}
	if dest != 0 {
		p.remaining(t, dest)
	}
}
func (p *page) remaining(t *task, dest uint64) {
	ns := uint64(0)
	if now := p.now(); t.deadline > now {
		ns = t.deadline - now
	}
	p.timespec(dest, ns)
}
func (t *task) restoreMask() {
	if t.hasMask {
		t.sigmask = t.savedMask
		t.hasMask = false
	}
}
func (p *page) poll(t *task, ptr, count, timeout, mask, size uint64) int64 {
	result := p.pollFDs(t, ptr, count, timeout, mask, size)
	if !t.blocked {
		t.restoreMask()
		if timeout != 0 && result >= 0 {
			if t.deadline == 0 {
				p.timespec(timeout, 0)
			} else {
				p.remaining(t, timeout)
			}
		}
	}
	return result
}

func (p *page) pollFDs(t *task, ptr, count, timeout, mask, size uint64) int64 {
	if count > 1024 {
		return -22
	}
	immediate := false
	if timeout != 0 {
		if t.deadline != 0 {
			immediate = p.now() >= t.deadline
		} else {
			ns := p.duration(timeout, 1000000000)
			if ns < 0 {
				return ns
			}
			if ns == 0 {
				immediate = true
			} else {
				t.deadline = p.now() + uint64(ns)
			}
		}
	}
	if mask != 0 && !t.hasMask {
		if size != 8 {
			return -22
		}
		if p.copyin(mask, 0, 8) < 0 {
			return -14
		}
		t.savedMask = t.sigmask
		t.hasMask = true
		t.sigmask = p.word(0) &^ ((1 << 8) | (1 << 18))
	}
	if immediate {
		// Mode 3 is a read-only level snapshot. No registration survives it.
		if rc := p.cancelWait(); rc < 0 {
			return rc
		}
		return p.scanPoll(ptr, count, 0, 3)
	}
	if rc := p.beginWait(t, 0); rc < 0 {
		return rc
	}
	return p.finishWait(t, p.scanPoll(ptr, count, registrations[p[21]], 0))
}

func (p *page) scanPoll(ptr, count, generation, mode uint64) int64 {
	if rc := p.refreshRings(); rc < 0 {
		return rc
	}
	ready := int64(0)
	for i := uint64(0); i < count; i++ {
		dest := ptr + 8*i
		if dest < ptr || p.copyin(dest, 0, 8) < 0 {
			return -14
		}
		item := p.word(0)
		fd, events := uint64(uint32(item)), (item>>32)&65535
		r := int64(0)
		if int32(fd) >= 0 {
			r = p.call(12, 5, generation, fd, events, mode)
		}
		if r < 0 {
			return r
		}
		if r != 0 {
			ready++
		}
		p.set(0, uint64(r))
		if p.copyout(dest+6, 0, 2) < 0 {
			return -14
		}
	}
	return ready
}

func (p *page) sleep(t *task, clock, flags, ptr, rem uint64) int64 {
	if flags&^1 != 0 || clock != 0 && clock != 1 && clock != 7 {
		return -22
	}
	var mode uint64
	if t.deadline == 0 {
		ns := p.duration(ptr, 1000000000)
		if ns <= 0 {
			return ns
		}
		t.deadline = uint64(ns)
		if flags == 0 {
			mode = 1
		} else if clock == 0 {
			mode = 2
		}
	}
	if rc := p.beginWait(t, mode); rc < 0 {
		return rc
	}
	if registrations[p[21]] == 0 {
		return 0
	}
	return p.finishWait(t, 0)
}

// Signals and alarms can wake a task independently of I/O readiness.
// Check masked signals without consuming them before switching contexts.
func (p *page) filterWaits(mask, pending, epoch uint64) (uint64, uint64) {
	exact := p[492] == 1 && pending == 0 && mask == waiting
	p[492] = 0
	candidates := mask & waiting
	if p.call(12, 4, candidates, changedIO, 0, 0) < 0 {
		return mask, 0
	}
	changed := changedIO
	changedIO &^= candidates
	runnable, next, now := p[8], p[9], p[10]
	// Only passive signal/child waits may accompany a longer sleep.
	sleeping, passive := false, candidates == waiting && mask == candidates
	// Keep the provider's order and skip slots it has already released.
	for left := candidates &^ runnable; left != 0; left &= left - 1 {
		i := uint64(bits.TrailingZeros64(left)) + 1
		bit := left & -left
		t := &tasks[i]
		// A descriptor, asynchronous operation, shared futex or indefinite
		// wait may need a device/control recheck independently of time.
		if exact && (!t.active || !t.blocked || registrations[i] == 0 ||
			t.waitnr != 101 && t.waitnr != 115 || t.deadline <= now || next == 0 || next > t.deadline) {
			exact = false
		}
		switch t.waitnr {
		case 56: // A FIFO peer opened after this thread began waiting.
			if t.fifoEpoch != fifoEpoch {
				continue
			}
		case 426:
			if changed&bit != 0 {
				continue
			}
		case 4: // io_getevents: a completion or destruction wakes the waiter.
			owner := t.leader
			if owner == 0 {
				owner = i
			}
			ctx := findAIO(owner, t.aioWait)
			if ctx == nil || ctx.count != 0 {
				continue
			}
			if t.deadline != 0 {
				sleeping = true
			}
		case 101, 115:
			sleeping = true
		case 98:
			if t.awoken {
				continue
			}
			if t.deadline != 0 {
				sleeping = true
			}
		case 95, 133, 260:
		default:
			passive = false
		}
		if pending&bit != 0 && (p.proc(13, i, 0, 0, 0) < 0 || p[10]&^t.sigmask != 0) {
			continue
		}
		if (t.waitnr == 95 || t.waitnr == 260) && t.childEpoch != epoch {
			if p.proc(13, i, 1, t.waitTarget, t.waitFlags) != -11 {
				continue
			}
			t.childEpoch = epoch
		}
		if t.alarm != 0 {
			if now >= t.alarm {
				continue
			}
			if next == 0 || t.alarm < next {
				next = t.alarm
			}
		}
		mask &^= bit
	}
	// All outstanding work is a registered clock wait. The provider
	// supplies its earliest absolute monotonic deadline, reduced above
	// for an earlier alarm. Never opt in for a missing or expired hint.
	if exact && mask == 0 && sleeping && next > now && int64(next) > 0 {
		p[492] = 2
		return mask, next
	}
	limit := now + 1000000
	if mask == 0 && sleeping && passive {
		limit = now + 5000000
	}
	if next == 0 || next > limit {
		next = limit
	}
	return mask, next
}

// Signal-only waits and wait4 have no descriptor or timer. A later signal
// or process-state change lets the scheduler retry the original syscall.
func (p *page) park(t *task) int64 {
	t.deadline = 0
	if rc := p.beginWait(t, 0); rc < 0 {
		return rc
	}
	return p.finishWait(t, 0)
}

func (p *page) parkIO(t *task, fd uint64, write bool) int64 {
	t.deadline = 0
	if rc := p.beginWait(t, 0); rc < 0 {
		return rc
	}
	mask, count := uint64(1), t.ioCount
	if write {
		mask = 4
	}
	// A large pipe write can make partial progress with one free byte.
	if count > 4096 {
		if write {
			count = 1
		} else {
			count = 4096
		}
	}
	rc := p.call(12, 5, registrations[p[21]], fd, mask|count<<16, 2)
	if rc > 0 {
		// Data or a hangup appeared after EAGAIN. Keep this task runnable.
		p.cancelWait()
		t.blocked = true
		return -11
	}
	return p.finishWait(t, rc)
}
