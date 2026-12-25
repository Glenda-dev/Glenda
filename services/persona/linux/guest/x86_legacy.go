//go:build glendaguest

package guest

func (p *page) x86Special(t *task, n, a, b, c, d, e uint64) int64 {
	switch n {
	case 7: // poll timeout is an int in milliseconds
		if b > 1024 {
			return -22
		}
		if int32(c) == 0 {
			if rc := p.cancelWait(); rc < 0 {
				return rc
			}
			return p.scanPoll(a, b, 0, 3)
		}
		if int32(c) > 0 && t.deadline == 0 {
			t.deadline = p.now() + uint64(uint32(c))*1000000
		}
		return p.poll(t, a, b, 0, 0, 0)
	case 23: // select takes a timeval, not a timespec
		if a > 1024 {
			return -22
		}
		if e != 0 && t.deadline == 0 {
			ns := p.duration(e, 1000000)
			if ns < 0 {
				return ns
			}
			t.deadline = p.now() + uint64(ns)
		}
		result := p.select6(t, a, b, c, d, 0, 0)
		if !t.blocked && e != 0 && result >= 0 {
			p.x86Remaining(t, e)
		}
		return result
	case 33: // dup2(fd,fd) must still validate fd
		if p.files(17, a, 0, 0, 0) < 0 {
			return -9
		}
		return int64(a)
	case 34:
		return p.park(t)
	case 37:
		now := p.now()
		var remaining uint64
		if t.alarm > now {
			remaining = t.alarm - now
		}
		t.alarm, t.alarmPeriod = 0, 0
		if uint32(a) != 0 {
			t.alarm = now + uint64(uint32(a))*1000000000
		}
		return int64((remaining + 999999999) / 1000000000)
	case 158: // arch_prctl
		switch a {
		case 0x1001, 0x1002: // ARCH_SET_GS, ARCH_SET_FS
			if b >= elfLimit {
				return -1
			}
			if a == 0x1001 {
				p[67] = b
			} else {
				p[65] = b
			}
			return 0
		case 0x1003, 0x1004:
			if a == 0x1003 {
				p.set(0, p[65])
			} else {
				p.set(0, p[67])
			}
			return p.copyout(b, 0, 8)
		}
		return -22
	case 201:
		sec := p.core(12, 0, 0, 0, 0) / 1000000000
		if a != 0 {
			p.set(0, uint64(sec))
			if p.copyout(a, 0, 8) < 0 {
				return -14
			}
		}
		return sec
	case 213:
		return -22
	}
	return -38
}

func (p *page) x86Remaining(t *task, ptr uint64) {
	var ns uint64
	if now := p.now(); t.deadline > now {
		ns = t.deadline - now
	}
	p.set(0, ns/1000000000)
	p.set(8, ns%1000000000/1000)
	p.copyout(ptr, 0, 16)
}
