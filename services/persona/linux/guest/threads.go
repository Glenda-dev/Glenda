//go:build glendaguest

package guest

func (t *task) shared() *task {
	if t.leader != 0 {
		return &tasks[t.leader]
	}
	return t
}
func (p *page) groupSlot(t *task) uint64 {
	if t.leader != 0 {
		return t.leader
	}
	return p[21]
}
func (p *page) getpid(t *task) uint64 {
	if t.leader != 0 {
		return t.tgid
	}
	return p[22]
}

// Each task keeps its own kernel register frame, TLS, mask, robust-list
// pointer and clear-tid address. The leader owns the process-wide state.
func (p *page) dropThread(slot uint64) bool {
	owner := p[21]
	if tasks[slot].leader != owner || p.core(17, slot, 0, 0, 0) < 0 {
		return false
	}
	p.abandonWait(&tasks[slot])
	rc := p.files(16, 0, 0, 0, 0)
	if p.core(17, owner, 0, 0, 0) < 0 || rc < 0 || p.core(16, slot, 0, 0, 0) < 0 || p.proc(19, slot, 0, 0, 0) < 0 {
		return false
	}
	tasks[slot] = task{}
	return true
}
func (p *page) dropSiblings() bool {
	for i := uint64(2); i <= 64; i++ {
		if tasks[i].leader == p[21] && !p.dropThread(i) {
			return false
		}
	}
	return true
}
func (p *page) hasSiblings() bool {
	for i := uint64(2); i <= 64; i++ {
		if tasks[i].leader == p[21] {
			return true
		}
	}
	return false
}
func (p *page) exitOne(t *task, status uint64) uint64 {
	if t.leader == 0 && !p.hasSiblings() {
		return p.exit(t, status)
	}
	if t.clearTid != 0 {
		p.set(0, 0)
		if p.copyout(t.clearTid, 0, 4) == 0 {
			p.wakeFutex(t, t.clearTid, 1, 0xffffffff, 0, 0, 0)
		}
		t.clearTid = 0
	}
	if t.leader == 0 {
		p.abandonWait(t)
		if p.proc(22, 3, 0, 0, 0) < 0 {
			return ^uint64(4)
		}
		t.rseq = rseqState{}
		t.exiting, t.exitCode = true, status
		return p.schedule()
	}
	slot, owner := p[21], t.leader
	if p.core(17, owner, 0, 0, 0) < 0 || !p.dropThread(slot) {
		return ^uint64(4)
	}
	leader := &tasks[owner]
	if leader.exiting && !p.hasSiblings() {
		return p.exit(leader, leader.exitCode)
	}
	return p.schedule()
}

// Wait registration and the expected-value check run without an intervening
// user return. Private keys use (mm,VA). Shared keys use a kernel-held
// non-reusable page lease and a word offset, including across aliases.
// The word queue outlives a temporary cancellation of the event on resume.
// An ignored signal must not expose a gap before the retried WAIT trap.
var futexQueued uint64

// The policy remains authoritative. A negative lookup can only complete
// an exact WAKE_PRIVATE without touching user memory. Conservatively keep
// the old interest until this transaction settles all re-arms.
func (p *page) removeFutex(bit uint64) {
	futexQueued &^= bit
	if p[488] != 0 {
		p[490] |= bit
	}
}

func (p *page) settleFutex() {
	p[490] &^= futexQueued
	if p[488] == 2 {
		// Reconstruct independently from the live wait queue on checked
		// builds. Shared page leases always require an ordinary call.
		for i, bits := uint64(1), futexQueued; bits != 0; i, bits = i+1, bits>>1 {
			if bits&1 != 0 && !tasks[i].futexShared {
				p[491] |= uint64(1) << (i - 1)
			}
		}
	}
}

func (p *page) futexPage(addr, flags, slot uint64) int64 {
	if flags&128 != 0 {
		return 0
	}
	return p.core(29, 4, addr, slot, 0)
}

// The selected address-space loan spans both comparisons. A separate
// version check prevents even a same-VA remap from validating an old word.
// Keep Linux result conversion here, outside the machine copy primitive.
func (p *page) compareWord(addr, version, expected uint64) int64 {
	return p.registerWord(addr, version, expected, 0)
}

func (p *page) registerWord(addr, version, expected, watch uint64) int64 {
	v := p.core(20, 18, addr, version, watch)
	if v == -116 || v >= 0 && uint32(v) != uint32(expected) {
		return -11
	}
	if v < 0 {
		return -14
	}
	return 0
}

func (p *page) wakeFutex(t *task, addr, count, mask, move, dst, flags uint64) int64 {
	key := p.futexPage(addr, flags, 0)
	if key < 0 {
		return key
	}
	if move != 0 {
		target := p.futexPage(dst, flags, 0)
		if target < 0 {
			return target
		}
		// A cross-mm waiter cannot be assigned a private key in another mm.
		if target != key {
			return -95
		}
		if key != 0 && (addr^dst)&4095 == 0 {
			// The calling task is running and cannot simultaneously be waiting.
			if p.futexPage(addr, flags, p[21]) < 0 {
				return -14
			}
			if p.core(29, 4, dst, p[21], 1) > 0 {
				return -22
			}
		}
	}
	var nw, nm uint64
	for i, bits := uint64(1), futexQueued; bits != 0 && (nw < count || nm < move); i, bits = i+1, bits>>1 {
		if bits&1 == 0 {
			continue
		}
		w := &tasks[i]
		if !w.active || w.waitnr != 98 || w.futexAddr == 0 || w.awoken || w.futexMask&mask == 0 || w.futexShared != (key != 0) {
			continue
		}
		if w.futexShared {
			if (w.futexAddr^addr)&4095 != 0 || p.core(29, 4, addr, i, 1) != 1 {
				continue
			}
		} else if w.futexAddr != addr || w.shared() != t.shared() {
			continue
		}
		if nw < count {
			w.awoken = true
			bit := uint64(1) << (i - 1)
			p.removeFutex(bit)
			p[471] |= bit
			nw++
		} else if nm < move {
			if w.futexShared && p.futexPage(dst, flags, i) != 1 {
				return -14
			}
			// A concurrent negative WAKE may precede this move, or
			// follow it. Never let it miss both the source and target.
			if !w.futexShared && p[488] != 0 && p.core(20, 19, i, dst, 0) < 0 {
				return -14
			}
			w.futexAddr = dst
			nm++
		}
	}
	return int64(nw + nm)
}
func (p *page) futex(t *task, addr, flags, val, timeout, addr2, val3 uint64) int64 {
	if addr&3 != 0 {
		return -22
	}
	op := flags &^ uint64(0x180)
	mask := uint64(0xffffffff)
	if op == 9 || op == 10 {
		mask = uint64(uint32(val3))
		if mask == 0 {
			return -22
		}
	}
	if flags&0x100 != 0 && op != 9 {
		return -38
	}
	switch op {
	case 1, 10:
		return p.wakeFutex(t, addr, uint64(uint32(val)), mask, 0, 0, flags)
	case 3, 4:
		if addr2&3 != 0 || addr2 == addr || int32(timeout) < 0 || int32(val) < 0 {
			return -22
		}
		if op == 4 {
			version := p.core(20, 17, 0, 0, 0)
			if rc := p.compareWord(addr, uint64(version), val3); rc != 0 {
				return rc
			}
		}
		return p.wakeFutex(t, addr, val, mask, timeout, addr2, flags)
	case 0, 9:
		bit := uint64(1) << (p[21] - 1)
		p.removeFutex(bit)
		if t.awoken {
			t.awoken = false
			t.futexAddr = 0
			return 0
		}
		var version uint64
		if t.futexAddr == 0 {
			version = uint64(p.core(20, 17, 0, 0, 0))
			if rc := p.compareWord(addr, version, val); rc != 0 {
				return rc
			}
			if timeout != 0 {
				n := p.duration(timeout, 1000000000)
				if n < 0 {
					return n
				}
				deadline := uint64(n)
				if op == 0 {
					deadline += p.now()
				} else if flags&0x100 != 0 {
					wall := uint64(p.core(12, 0, 0, 0, 0))
					if deadline <= wall {
						return -110
					}
					deadline = deadline - wall + p.now()
				}
				if deadline == 0 {
					return -110
				}
				t.deadline = deadline
			}
			key := p.futexPage(addr, flags, p[21])
			if key < 0 {
				return key
			}
			t.futexShared = key != 0
			t.futexAddr, t.futexMask = addr, mask
		}
		if t.deadline != 0 && t.deadline <= p.now() {
			t.futexAddr = 0
			return -110
		}
		if rc := p.beginWait(t, 0); rc < 0 {
			t.futexAddr = 0
			return rc
		}
		if registrations[p[21]] == 0 {
			t.futexAddr = 0
			return -110
		}
		rc := p.finishWait(t, 0)
		// The registration is visible before rechecking the word. Other
		// threads may store while we arm the event. WAKE observes the same
		// policy order. An already queued or requeued waiter keeps its key.
		if t.blocked && version != 0 {
			var watch uint64
			if p[488] != 0 && !t.futexShared {
				watch = p[21]
			}
			if changed := p.registerWord(addr, version, val, watch); changed != 0 {
				p[475] = 1
				t.blocked = false
				rc = changed
				if cancel := p.cancelWait(); cancel < 0 {
					rc = cancel
				}
			}
		}
		if t.blocked {
			futexQueued |= bit
		} else {
			t.futexAddr = 0
		}
		return rc
	}
	return -38
}
