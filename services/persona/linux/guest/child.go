//go:build glendaguest

package guest

// Internal UnixProcess.wait filters above the 32-bit Linux flags word.
const (
	waitNoExit   = 1 << 32
	waitGroupOne = 1 << 33
)

func (p *page) waitid(t *task, which, id, info, options, usage uint64) int64 {
	const nowait = 0x1000000
	options = uint64(uint32(options))
	if options & ^uint64(0xe000000f|nowait) != 0 || options&14 == 0 {
		return -22
	}
	flags := options &^ (4 | nowait)
	if options&4 == 0 {
		flags |= waitNoExit
	}
	id = uint64(uint32(id))
	nonblock := false
	switch which {
	case 0:
		id = ^uint64(0)
	case 1:
		if int32(id) <= 0 {
			return -22
		}
	case 2:
		if int32(id) < 0 {
			return -22
		}
		if id == 1 {
			flags |= waitGroupOne
		}
		id = -id
	case 3:
		pid := p.files(40, id, 0, 0, 0)
		if pid < 0 {
			return pid
		}
		nonblock = p.files(11, id, 3, 0, 0)&0x800 != 0 && flags&1 == 0
		id = uint64(pid)
	default:
		return -22
	}
	return p.childResult(t, id, info, flags, usage, true, options&nowait != 0, nonblock)
}

func (p *page) wait(t *task, pid, status, flags, usage uint64) int64 {
	return p.childResult(t, pid, status, uint64(uint32(flags)), usage, false, false, false)
}

func (p *page) childResult(t *task, pid, status, flags, usage uint64, info, peek, nonblock bool) int64 {
	r := p.proc(5, pid, flags, 0, 0)
	if r == -11 && !nonblock {
		t.childEpoch, t.waitTarget, t.waitFlags = p[12], pid, flags
		return p.park(t)
	}
	if r < 0 {
		return r
	}
	if r == 0 {
		if info && status != 0 {
			p.zero(128)
			return p.copyout(status, 0, 128)
		}
		return 0
	}
	slot, code, uid, state := p[8], p[9], p[10], p[11]
	cpu := tasks[slot].totalTime()
	if status != 0 {
		size := uint64(4)
		if info {
			size = 128
			p.zero(size)
			reason, value := uint64(1), code>>8 // CLD_EXITED
			switch {
			case state == 1:
				reason, value = 6, 18 // CLD_CONTINUED
			case state == 2:
				reason = 5 // CLD_STOPPED
			case code&127 != 0:
				reason, value = 2, code&127 // CLD_KILLED
			}
			p.set(0, 17)
			p.set(8, reason)
			p.set(16, uint64(r)|uid<<32)
			p.set(24, value)
		} else {
			p.set(0, code)
		}
		if p.copyout(status, 0, size) < 0 {
			return -14
		}
	}
	if usage != 0 && p.putUsage(usage, cpu) < 0 {
		return -14
	}
	if peek {
		return 0
	}
	if p.proc(5, pid, flags, 1, 0) != r {
		return -5
	}
	if state == 3 {
		if p.core(16, slot, 0, 0, 0) < 0 {
			return -5
		}
		t.shared().usage.children.user += cpu.user
		t.shared().usage.children.system += cpu.system
		tasks[slot] = task{}
	}
	p.trace(1011, uint64(r), code, slot)
	if info {
		return 0
	}
	return r
}

func (p *page) pidfdSignal(fd, sig, info, flags uint64) int64 {
	if flags != 0 || info != 0 {
		return -22
	}
	pid := p.files(40, fd, 0, 0, 0)
	if pid < 0 {
		return pid
	}
	return p.proc(11, uint64(pid), sig, 0, 0)
}
