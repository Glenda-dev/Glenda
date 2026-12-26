//go:build glendaguest

package guest

func (p *page) proc(op, a, b, c, d uint64) int64 { return p.call(8, op, a, b, c, d) }
func (p *page) now() uint64                      { return uint64(p.core(7, 0, 0, 0, 0)) }
func (p *page) spreg() uint64 {
	if p[1] == 62 {
		return xSP
	}
	if p[1] == 183 {
		return 63
	}
	if p[1] == 258 {
		return 35
	}
	return 34
}

func (p *page) refresh() int64 {
	if r := p.proc(6, 0, 0, 0, 0); r < 0 {
		return r
	}
	if p[22] == p[8] && p[23] == p[9] && p[24] == p[10] && p[25] == p[11] {
		return 0
	}
	return p.core(18, p[8], p[9], p[10], p[11])
}

func (p *page) clone(t *task, flags, stack, ptid, tls, ctid uint64) int64 {
	// The supported thread profile matches musl and Go. Other sharing
	// combinations cannot silently acquire the full process table.
	const vfork = 0x4000
	const pidfd = 0x1000
	if flags&pidfd != 0 && flags&(0x100000|0x10000) != 0 {
		return -22
	}
	const threadSet = 0x100 | 0x200 | 0x400 | 0x800 | 0x10000
	const tidFlags = 0x80000 | 0x100000 | 0x200000 | 0x1000000
	owner, share, fileOp := uint64(0), uint64(0), uint64(14)
	if flags&0x10000 != 0 {
		if flags&threadSet != threadSet || flags&^(uint64(threadSet)|tidFlags|0x40000|0x400000) != 0 || stack == 0 {
			return -22
		}
		owner, share, fileOp = p.groupSlot(t), 1, 38
	} else if flags&^(uint64(255)|0x100|vfork|pidfd|tidFlags) != 0 || flags&0x100 != 0 && flags&vfork == 0 {
		return -38
	}
	group := p.groupSlot(t)
	if share == 0 && viewCount[group] > 0 && int(viewCount[group]) > freeViews() {
		return -12
	}
	pid := p.proc(2, flags&255, p.now()/10000000, owner, 0)
	if pid < 0 {
		return pid
	}
	slot := p[8]
	if flags&0x100000 != 0 {
		p.set(0, uint64(pid))
		if p.copyout(ptid, 0, 4) < 0 {
			p.proc(3, slot, 0, 0, 0)
			return -14
		}
	}
	i := p.argreg()
	tp := uint64(36)
	if p[1] == 258 {
		tp = 34
	}
	saved, oldSP, oldTLS, oldTP := p[i], p[p.spreg()], p[65], p[tp]
	p[i] = 0
	if stack != 0 {
		p[p.spreg()] = stack
	}
	if flags&0x80000 != 0 {
		p[65] = tls
		if p[1] == 243 || p[1] == 258 {
			p[tp] = tls
		}
	}
	r := p.core(13, slot, share, 0, 0)
	p[i], p[p.spreg()], p[65], p[tp] = saved, oldSP, oldTLS, oldTP
	if r < 0 {
		p.proc(3, slot, 0, 0, 0)
		return r
	}
	if r = p.files(fileOp, slot, 0, 0, 0); r < 0 {
		p.core(16, slot, 0, 0, 0)
		p.proc(3, slot, 0, 0, 0)
		return r
	}
	// Allocate the handle after duplicating the table. The child must not
	// inherit a descriptor for itself.
	if flags&pidfd != 0 {
		fd := p.files(39, uint64(pid), 0, 0, 0)
		if fd >= 0 {
			p.set(0, uint64(fd))
			if p.copyout(ptid, 0, 4) < 0 {
				p.files(2, uint64(fd), 0, 0, 0)
				fd = -14
			}
		}
		if fd < 0 {
			parent := p[21]
			if p.core(17, slot, 0, 0, 0) < 0 {
				return -5
			}
			rc := p.files(16, 0, 0, 0, 0)
			if p.core(17, parent, 0, 0, 0) < 0 || rc < 0 || p.core(16, slot, 0, 0, 0) < 0 || p.proc(3, slot, 0, 0, 0) < 0 {
				return -5
			}
			return fd
		}
	}
	if share == 0 {
		copyViews(group, slot)
	}
	child := &tasks[slot]
	*child = *t
	child.usage = accounting{}
	child.aioWait, child.aioDone = 0, 0
	child.leader, child.tgid = owner, 0
	child.futexAddr, child.futexMask, child.awoken = 0, 0, false
	child.exiting, child.blocked, child.waitnr = false, false, 0
	if owner != 0 {
		child.tgid = p.getpid(t)
		child.altStack, child.altSize = 0, 0
	} else if t.leader != 0 {
		leader := t.shared()
		child.actions = leader.actions
		child.mmap, child.brk = leader.mmap, leader.brk
	}
	child.alarm, child.alarmPeriod, child.deadline = 0, 0, 0
	child.setTid, child.clearTid, child.tid, child.robust = 0, 0, 0, 0
	if flags&0x1000000 != 0 {
		child.setTid = ctid
	}
	if flags&0x200000 != 0 {
		child.clearTid = ctid
	}
	child.parent = 0
	if flags&vfork != 0 {
		child.parent = p[21]
	}
	p.trace(1010, uint64(pid), slot, flags)
	return pid
}

func (p *page) exit(t *task, status uint64) uint64 {
	if t.leader != 0 {
		if p.core(17, t.leader, 0, 0, 0) < 0 {
			return ^uint64(4)
		}
		t = &tasks[p[21]]
	}
	if !p.dropSiblings() {
		return ^uint64(4)
	}
	p.abandonWait(t)
	p.dropAIO(p[21], aioExit)
	p.trace(1003, p[22], status, p[64])
	if t.clearTid != 0 {
		p.set(0, 0)
		p.copyout(t.clearTid, 0, 4)
	}
	if p[22] == p[25] {
		p.call(10, 15, p[25], 0, 0, 0)
	}
	if p.syncViews(p[21], 0, userLimit) < 0 || p.cutViews(p[21], 0, userLimit) < 0 {
		return ^uint64(4)
	}
	p.files(16, 0, 0, 0, 0)
	changedIO |= waiting
	p.proc(4, status, 0, 0, 0)
	t.parent = 0
	t.active = false
	if p[21] == 1 {
		// Quiesce and release all surviving descendants before checkpoint.
		for i := uint64(2); i <= 64; i++ {
			if p.proc(18, i, 0, 0, 0) < 0 {
				continue
			}
			if p.core(17, i, 0, 0, 0) < 0 {
				return ^uint64(4)
			}
			if tasks[i].active {
				p.abandonWait(&tasks[i])
				p.dropAIO(i, aioExit)
				if p.syncViews(i, 0, userLimit) < 0 || p.cutViews(i, 0, userLimit) < 0 {
					return ^uint64(4)
				}
				p.files(16, 0, 0, 0, 0)
			}
			if p.core(17, 1, 0, 0, 0) < 0 || p.core(16, i, 0, 0, 0) < 0 {
				return ^uint64(4)
			}
		}
		return 1
	}
	return p.schedule()
}

func (p *page) schedule() uint64 {
	p.terminalSignals()
	p.proc(13, 0, 0, 0, 0)
	mask, pending, epoch := p[8], p[9], p[12]
	for i := uint64(1); i <= 64; i++ {
		if tasks[i].exiting {
			mask &^= uint64(1) << (i - 1)
		}
		if tasks[i].parent != 0 {
			mask &^= uint64(1) << (tasks[i].parent - 1)
		}
	}
	var hint uint64
	if mask&waiting != 0 {
		mask, hint = p.filterWaits(mask, pending, epoch)
	}
	if mask == 0 {
		p[8] = hint
		return 2
	}
	current := p[21]
	ranked := mask>>current | mask<<(64-current)
	pos := p.call(1, 1, ranked, 0, 0, 0)
	if pos < 1 || pos > 64 {
		return ^uint64(4)
	}
	next := ((current + uint64(pos) - 1) & 63) + 1
	if current != next && p.core(17, next, 0, 0, 0) < 0 {
		return ^uint64(4)
	}
	if p.refresh() < 0 {
		return ^uint64(4)
	}
	t := &tasks[next]
	p.cancelWait()
	p.credentials(t)
	if t.setTid != 0 {
		p.set(0, p[22])
		p.copyout(t.setTid, 0, 4)
		t.setTid = 0
	}
	return p.signals(t)
}

func (p *page) process(t *task, n, a, b, c, d, e uint64) int64 {
	switch n {
	case 124:
		return 0
	case 129, 130:
		if n == 130 && int32(a) <= 0 {
			return -22
		}
		return p.proc(11, a, b, 0, 0)
	case 131:
		if int32(a) <= 0 || int32(b) <= 0 {
			return -22
		}
		slot := p.proc(17, b, 0, 0, 0)
		if slot < 1 || tasks[slot].leader == 0 && a != b || tasks[slot].leader != 0 && tasks[slot].tgid != a {
			return -3
		}
		return p.proc(11, b, c, 0, 0)
	case 154, 155, 156, 157:
		op := n - 146
		if n == 157 {
			op = 7
		}
		r := p.proc(op, uint64(uint32(a)), uint64(uint32(b)), 0, 0)
		if r >= 0 && (n == 157 || n == 154) {
			p.refresh()
		}
		return r
	case 220:
		return p.clone(t, a, b, c, d, e)
	case 221:
		return p.execveat(t, atCwd, a, b, c, 0)
	case 281:
		return p.execveat(t, a, b, c, d, uint64(uint32(e)))
	case 260:
		return p.wait(t, a, b, c, d)
	}
	return -38
}
