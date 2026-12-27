//go:build glendaguest

package guest

import "math/bits"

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

func (p *page) cloneTask(t *task, flags, stack, ptid, tls, ctid uint64, resetHandlers bool) int64 {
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
	// vfork shares memory until exec or exit but keeps a private fd table.
	// posix_spawn publishes exec failures to the suspended parent this way.
	shareVM := (flags & 0x100) >> 8
	r := p.core(13, slot, shareVM, 0, 0)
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
	child.privateBarrier = t.shared().privateBarrier
	child.peerReady = false
	if flags&0x100 != 0 { // CLONE_VM, including vfork
		child.rseq = rseqState{}
	}
	child.usage = accounting{}
	child.aioWait, child.aioDone = 0, 0
	child.ringWait, child.ringDone = 0, 0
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
		// Worker slots can hold stale copies after a process-wide setrlimit.
		child.soft, child.hard = leader.soft, leader.hard
	}
	if resetHandlers {
		for i := 1; i <= 64; i++ {
			if child.actions[i][0] != 1 {
				child.actions[i] = [4]uint64{}
			}
		}
	}
	child.alarm, child.alarmPeriod, child.deadline = 0, 0, 0
	child.setTid, child.clearTid, child.tid, child.robust = 0, 0, 0, 0
	if flags&0x1000000 != 0 {
		child.setTid = ctid
	}
	if flags&0x200000 != 0 {
		child.clearTid = ctid
	}
	var suspended uint64
	if flags&vfork != 0 {
		suspended = p[21]
	}
	setVforkParent(slot, suspended)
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
	// A sibling can call exit_group while the leader is running or
	// queued elsewhere. Withdraw the leader before reclaiming its group.
	if p.parallelActive() && p[321]&(1<<(p[21]-1)) != 0 && p.core(20, 16, p[21], 0, 0) < 0 {
		return ^uint64(4)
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
	setVforkParent(p[21], 0)
	t.rseq = rseqState{}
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

// The child can be running on another CPU or absent from the ready
// set, while its vfork parent must remain blocked. Keep child slots,
// not parent bits, so that releasing one child cannot release another.
var vforkChildren uint64

func setVforkParent(slot, parent uint64) {
	tasks[slot].parent = parent
	bit := uint64(1) << (slot - 1)
	if parent == 0 {
		vforkChildren &^= bit
	} else {
		vforkChildren |= bit
	}
}

func clearTask(slot uint64) {
	setVforkParent(slot, 0)
	tasks[slot] = task{}
}

func (p *page) eligible(mask uint64, exact bool) (uint64, bool) {
	scan := mask | vforkChildren
	if exact {
		// Deep idle admission also needs to exclude active tasks that
		// the process provider omitted. Do not infer this from readiness.
		scan = ^uint64(0)
	}
	for ; scan != 0; scan &= scan - 1 {
		i := bits.TrailingZeros64(scan)
		t := &tasks[i+1]
		bit := uint64(1) << i
		if exact && t.active && waiting&bit == 0 {
			exact = false
		}
		if t.exiting || (mask&bit != 0 && !t.affinity.empty() && p.chooseCPU(&t.affinity) == 0) {
			mask &^= bit
		}
		if t.parent != 0 {
			mask &^= uint64(1) << (t.parent - 1)
		}
	}
	return mask, exact
}

func (p *page) schedule() uint64 {
selectTask:
	flush := p[494]
	p[494] = 0
	// Consume the offer once. A recursive selection cannot reuse a reply.
	offered := p[492] == 1 && p[320] != 0 && p[321] == 0
	p[492] = 0
	// No new selection on an evacuating CPU. Keep waits and signals on
	// their original task until a survivor has an actual slot.
	if p[483] != 0 {
		return 2
	}
	quiet := p.terminalSignals()
	listed := p.proc(13, 0, 0, 0, 0)
	mask, pending, epoch, adjusted := p[8], p[9], p[12], p[13]
	exact := offered && quiet && listed == 0 && pending == 0 && mask == waiting
	// A slot stays owned across user mode, a local trap, and the wait
	// for the non-reentrant management service. It cannot be lent twice.
	if p.parallelActive() {
		mask &^= p[321]
	}
	mask, exact = p.eligible(mask, exact)
	if p[493] == 2 {
		mask = p.refillCandidates(mask)
	}
	var hint uint64
	if mask&waiting != 0 {
		if exact && mask == waiting {
			p[492] = 1
		}
		mask, hint = p.filterWaits(mask, pending, epoch)
	}
	if flush != 0 && flush <= 64 && flush == p[21] && tasks[flush].flushTicket != 0 {
		other := mask &^ (uint64(1) << (flush - 1))
		if other != 0 || p[321] != 0 {
			mask = other
		}
	}
	if mask == 0 {
		p[8] = hint
		return 2
	}
	candidates := mask
	peers := mask &^ (pending | adjusted | waiting)
	current := p[21]
	// Keep the ordinary round-robin path when all contenders have nice 0.
	if adjusted&mask != 0 && mask&(mask-1) != 0 {
		next := uint64(p.proc(13, 0, 2, mask, 0))
		if next < 1 || next > 64 || mask&(1<<(next-1)) == 0 {
			return ^uint64(4)
		}
		mask = uint64(1) << (next - 1)
	} else if adjusted&mask == 0 {
		mask = p.wakeCandidates(mask, pending)
	}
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
	if t.flushTicket != 0 {
		if p[493] != 1 {
			return ^uint64(4)
		}
		var nonblocking uint64
		if candidates&^(uint64(1)<<(next-1)) != 0 {
			nonblocking = 1
		}
		r := p.core(19, 2, p[22], t.flushTicket, nonblocking)
		if r > 0 {
			// A pending barrier retains its ticket. Each new barrier
			// has its own reservation. Do not expose either ID to user mode.
			t.flushTicket = uint64(r)
			p[494] = next
			goto selectTask
		}
		if r == -116 {
			return ^uint64(4)
		}
		t.flushTicket = 0
		p[p.argreg()] = uint64(r)
	}
	if p.parallelActive() {
		p[396] = 0
		if !t.affinity.empty() {
			p[396] = p.chooseCPU(&t.affinity)
			if p[396] == 0 {
				return ^uint64(4)
			}
		}
	}
	registered := registrations[next] != 0
	withdrawn := p.withdrawWait()
	if withdrawn < 0 {
		return ^uint64(4)
	}
	if registered && pending&(1<<(next-1)) == 0 && (t.deadline == 0 || withdrawn == 0) {
		p.finishWake(t)
	}
	p.credentials(t)
	if t.setTid != 0 {
		p.set(0, p[22])
		p.copyout(t.setTid, 0, 4)
		t.setTid = 0
	}
	// A timer, blocking call or voluntary yield can all switch threads.
	// Check the selected context at resume, never a stale slot during idle.
	if !p.rseqResume(t) {
		return p.rseqFault(t)
	}
	result := p.signals(t)
	if result == 0 && p[21] == next && t.active {
		t.peerReady = true
		if p.parallelActive() {
			p[326] = 1
			p.offerPeers(peers)
			p.suggestRefill(candidates, next)
			if p[473]&4 != 0 {
				unserved &^= p[322] | (uint64(1) << (next - 1))
			}
		}
	}
	return result
}

func (p *page) process(t *task, n, a, b, c, d, e uint64) int64 {
	switch n {
	case 124:
		p.cycleWitness(t, a, b, c)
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
		if p[1] == 258 { // LoongArch passes child_tid before tls.
			d, e = e, d
		}
		return p.cloneTask(t, a, b, c, d, e, false)
	case 221:
		return p.execveat(t, atCwd, a, b, c, 0)
	case 281:
		return p.execveat(t, a, b, c, d, uint64(uint32(e)))
	case 260:
		return p.wait(t, a, b, c, d)
	}
	return -38
}
