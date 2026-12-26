//go:build glendaguest

package guest

func (p *page) lock(t *task, fd, cmd, arg uint64, bsd bool) int64 {
	if bsd {
		r := p.files(32, fd, cmd, 0, 0)
		if r == -11 && cmd&4 == 0 {
			t.blocked = true
		}
		return r
	}
	if p.copyin(arg, 0, 32) < 0 {
		return -14
	}
	r := p.files(33, fd, cmd, 0, 0)
	if r == -11 && (cmd == 7 || cmd == 38) {
		t.blocked = true
	}
	if r >= 0 && (cmd == 5 || cmd == 36) && p.copyout(arg, 0, 32) < 0 {
		return -14
	}
	return r
}

func (p *page) sendfile(out, in, offset, count uint64) int64 {
	var pos uint64
	if offset != 0 {
		if p.copyin(offset, 0, 8) < 0 {
			return -14
		}
		pos = p.word(0)
	} else {
		r := p.files(5, in, 0, 1, 0)
		if r < 0 {
			return r
		}
		pos = uint64(r)
	}
	if count > p[3] {
		count = p[3]
	}
	got := p.files(18, in, count, pos, 0)
	if got <= 0 {
		return got
	}
	n := p.files(4, out, uint64(got), 0, 0)
	if n > 0 {
		if offset != 0 {
			p.set(0, pos+uint64(n))
			if p.copyout(offset, 0, 8) < 0 {
				return -14
			}
		} else {
			p.files(5, in, pos+uint64(n), 0, 0)
		}
	}
	return n
}

func (p *page) alarmTimer(t *task, kind, new, old uint64) int64 {
	if kind != 0 {
		return -22
	}
	now := p.now()
	var remain uint64
	if t.alarm > now {
		remain = t.alarm - now
	}
	period := t.alarmPeriod
	if new != 0 {
		delta := p.duration(new, 1000000)
		value := p.duration(new+16, 1000000)
		if delta < 0 {
			return delta
		}
		if value < 0 {
			return value
		}
		t.alarmPeriod, t.alarm = uint64(delta), 0
		if value != 0 {
			t.alarm = now + uint64(value)
		}
	}
	if old != 0 {
		p.set(0, period/1000000000)
		p.set(8, (period%1000000000)/1000)
		p.set(16, remain/1000000000)
		p.set(24, (remain%1000000000)/1000)
		return p.copyout(old, 0, 32)
	}
	return 0
}

func (p *page) timedSignal(t *task, set, info, timeout, size uint64) int64 {
	if size != 8 {
		return -22
	}
	if p.copyin(set, 0, 8) < 0 {
		return -14
	}
	mask := p.word(0)
	if r := p.timeout(t, timeout); r < 0 {
		return r
	}
	sig := p.proc(12, ^mask, 0, 0, 0)
	if sig == 0 {
		if t.deadline == 0 || p.now() < t.deadline {
			t.blocked = true
		}
		return -11
	}
	if info != 0 {
		p.zero(128)
		p.set(0, uint64(sig))
		p.set(16, p[9])
		if p.copyout(info, 0, 128) < 0 {
			return -14
		}
	}
	return sig
}

var ctrlAltDel bool

func (p *page) reboot(t *task, a, b, c uint64) int64 {
	if t.euid != 0 {
		return -1
	}
	if uint32(a) != 0xfee1dead || uint32(b) != 0x28121969 && uint32(b) != 0x05121996 && uint32(b) != 0x16041998 && uint32(b) != 0x20112000 {
		return -22
	}
	switch uint32(c) {
	case 0:
		ctrlAltDel = false
	case 0x89abcdef:
		ctrlAltDel = true
	case 0x1234567, 0xcdef0123, 0x4321fedc:
		// This is a request to end this environment. It conveys no
		// authority over another environment or its machine.
		t.shutdown = true
	default:
		return -22
	}
	return 0
}

func (p *page) uname(dest uint64) int64 {
	var names [2][65]byte
	for i := uint64(0); i < 2; i++ {
		n := p.files(26, i, 0, 0, 0)
		if n < 0 || n > 64 {
			return -5
		}
		for j := uint64(0); j < uint64(n); j++ {
			names[i][j] = p.get(j)
		}
	}
	p.zero(390)
	p.text(0, "Linux")
	p.text(130, "6.6.0-glenda")
	p.text(195, "Glenda")
	if p[1] == 62 {
		p.text(260, "x86_64")
	} else if p[1] == 183 {
		p.text(260, "aarch64")
	} else if p[1] == 258 {
		p.text(260, "loongarch64")
	} else {
		p.text(260, "riscv64")
	}
	for i := uint64(0); i < 65; i++ {
		p.put(65+i, names[0][i])
		p.put(325+i, names[1][i])
	}
	return p.copyout(dest, 0, 390)
}

func (p *page) sysinfo(ptr uint64) int64 {
	p.zero(112)
	p.set(0, p.now()/1000000000)
	p.set(32, uint64(p.core(20, 0, 0, 0, 0)))
	p.set(40, uint64(p.core(20, 1, 0, 0, 0)))
	total := uint64(0)
	for i := uint64(1); i <= 64; i++ {
		if p.proc(18, i, 0, 0, 0) > 0 {
			total++
		}
	}
	p.set(80, total)
	p.set(104, 1)
	return p.copyout(ptr, 0, 112)
}

func (p *page) rlimit(t *task, pid, kind, src, dst uint64) int64 {
	if pid != 0 && pid != p[22] && pid != p.getpid(t) {
		return -3
	}
	if kind > 15 {
		return -22
	}
	limits := t.shared()
	soft, hard := limits.soft[kind], limits.hard[kind]
	if src != 0 {
		if p.copyin(src, 0, 16) < 0 {
			return -14
		}
		next, max := p.word(0), p.word(8)
		if next > max {
			return -22
		}
		if max > hard && (t.euid != 0 || kind == 7 || kind == 6 || kind == 3) {
			return -1
		}
		limits.soft[kind], limits.hard[kind] = next, max
	}
	if dst != 0 {
		p.set(0, soft)
		p.set(8, hard)
		return p.copyout(dst, 0, 16)
	}
	return 0
}

func (t *task) limits() {
	for i := 0; i < 16; i++ {
		t.soft[i], t.hard[i] = ^uint64(0), ^uint64(0)
	}
	t.soft[3], t.hard[3] = stackSize, stackSize
	t.soft[4] = 0
	t.soft[6], t.hard[6] = 64, 64
	t.soft[7], t.hard[7] = 128, 128
	t.soft[8], t.hard[8] = 8<<20, 8<<20 // RLIMIT_MEMLOCK
	t.soft[13], t.hard[13] = 0, 0       // RLIMIT_NICE
}

func (p *page) klog(t *task, action, user, size uint64) int64 {
	if t.euid != 0 {
		return -1
	}
	switch action {
	case 10:
		return 16384
	case 5:
		return p.core(22, 0, 1, 0, 0)
	case 3, 4:
		n := p.core(22, size, action-3, 0, 0)
		if n > 0 && p.copyout(user, 0, uint64(n)) < 0 {
			return -14
		}
		return n
	}
	return -95
}

func (p *page) prctl(t *task, op, a, b, c, d uint64) int64 {
	switch op {
	case 1: // PR_SET_PDEATHSIG
		return p.proc(22, 1, a, 0, 0)
	case 2: // PR_GET_PDEATHSIG
		sig := p.proc(22, 2, 0, 0, 0)
		if sig < 0 {
			return sig
		}
		p.set(0, uint64(sig))
		return p.copyout(a, 0, 4)
	case 3: // PR_GET_DUMPABLE
		return p.proc(23, 0, 0, 0, 0)
	case 4: // PR_SET_DUMPABLE
		return p.proc(23, 1, a, 0, 0)
	case 21: // PR_GET_SECCOMP
		if t.filter != 0 {
			return 2
		}
		return 0
	case 22: // PR_SET_SECCOMP
		if a != 2 {
			return -22
		}
		return p.seccomp(t, 1, 0, b)
	case 15: // PR_SET_NAME, truncated to TASK_COMM_LEN minus the NUL
		n := p.cstring(a, 15, 15)
		if n < 0 {
			return n
		}
		var name [16]byte
		var packed [2]uint64
		for i := uint64(0); i < uint64(n); i++ {
			name[i] = p.get(i)
			packed[i/8] |= uint64(name[i]) << ((i % 8) * 8)
		}
		if rc := p.proc(25, packed[0], packed[1], 0, 0); rc < 0 {
			return rc
		}
		t.name = name
		return 0
	case 16: // PR_GET_NAME
		for i := uint64(0); i < 16; i++ {
			p.put(i, t.name[i])
		}
		return p.copyout(a, 0, 16)
	case 23:
		if a > 40 {
			return -22
		}
		return int64(t.capBound >> a & 1)
	case 24:
		if a > 40 {
			return -22
		}
		if t.euid != 0 || t.capBound&(1<<8) == 0 {
			return -1
		}
		t.capBound &^= 1 << a
		return 0
	case 38:
		if a != 1 || b|c|d != 0 {
			return -22
		}
		t.noNewPrivs = true
		return 0
	case 39:
		if a|b|c|d != 0 {
			return -22
		}
		if t.noNewPrivs {
			return 1
		}
		return 0
	}
	return -22
}
