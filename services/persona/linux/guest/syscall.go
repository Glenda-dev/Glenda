//go:build glendaguest

package guest

func (p *page) ioctl(fd, cmd, arg uint64) int64 {
	// Linux takes an unsigned int request. musl passes a signed int,
	// which can arrive sign-extended for read-direction tty requests.
	cmd = uint64(uint32(cmd))
	var in, out uint64
	switch cmd {
	case 0x5401:
		out = 36
	case 0x5402, 0x5403, 0x5404:
		in = 36
	case 0x802c542a: // TCGETS2
		out = 44
	case 0x402c542b, 0x402c542c, 0x402c542d: // TCSETS2, TCSETSW2, TCSETSF2
		in = 44
	case 0x80045430, 0x80045439, 0x540f, 0x541b, 0x5429, 0x5411:
		out = 4
	case 0x40045431, 0x5410, 0x5421, 0x5452:
		in = 4
	case 0x5413:
		out = 8
	case 0x5414:
		in = 8
	default:
		return p.files(22, fd, cmd, arg, 0)
	}
	if in != 0 && p.copyin(arg, 0, in) < 0 {
		return -14
	}
	// Capture only ECHO from the low byte of c_lflag. The control bytes
	// and terminal input never belong in a termios trace.
	var echo uint64
	if traceAll && (in == 36 || in == 44) {
		echo = uint64(p.get(12) & 8)
	}
	r := p.files(22, fd, cmd, in+out, 0)
	if traceAll && (in == 36 || in == 44) && r == 0 {
		p.trace(1014, fd, p[22], echo)
	}
	if r >= 0 && out > 0 && p.copyout(arg, 0, out) < 0 {
		return -14
	}
	return r
}

func (p *page) clock(id, ptr uint64, usec bool) int64 {
	var now int64
	switch id {
	case 0, 5:
		now = p.core(12, 0, 0, 0, 0)
	case 1, 4, 6, 7:
		now = p.core(7, 0, 0, 0, 0)
	default:
		return -22
	}
	fraction := uint64(now) % 1000000000
	if usec {
		fraction /= 1000
	}
	p.set(0, uint64(now)/1000000000)
	p.set(8, fraction)
	return p.copyout(ptr, 0, 16)
}

func (p *page) sigaction(t *task, sig, act, old, size uint64) int64 {
	if sig < 1 || sig > 64 || sig == 9 || sig == 19 || size != 8 {
		return -22
	}
	record := &t.shared().actions[sig]
	prev := *record
	n := uint64(32)
	if p[1] == 243 || p[1] == 258 {
		n = 24
	}
	if act != 0 {
		if p.copyin(act, 0, n) < 0 {
			return -14
		}
		record[0], record[1], record[3] = p.word(0), p.word(8), p.word(n-8)
		if n == 32 {
			record[2] = p.word(16)
		}
	}
	if old != 0 {
		p.set(0, prev[0])
		p.set(8, prev[1])
		p.set(16, prev[2])
		p.set(n-8, prev[3])
		return p.copyout(old, 0, n)
	}
	return 0
}

func (p *page) sigmask(t *task, how, set, old, size uint64) int64 {
	if size != 8 {
		return -22
	}
	prev := t.sigmask
	if set != 0 {
		if p.copyin(set, 0, 8) < 0 {
			return -14
		}
		v := p.word(0) &^ ((1 << 8) | (1 << 18))
		switch how {
		case 0:
			t.sigmask |= v
		case 1:
			t.sigmask &^= v
		case 2:
			t.sigmask = v
		default:
			return -22
		}
	}
	if old != 0 {
		p.set(0, prev)
		return p.copyout(old, 0, 8)
	}
	return 0
}

func (p *page) syscall(t *task, n, a, b, c, d, e, f uint64) int64 {
	switch n {
	case 0, 1, 2, 3, 4:
		return p.aio(t, n, a, b, c, d, e)
	case 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 33, 34, 35, 36, 37, 38, 43, 44, 45, 48, 50, 52, 53, 54, 55, 78, 79, 80, 88, 276, 291, 439, 452:
		return p.fsops(n, a, b, c, d, e, f)
	case 17:
		r := p.files(13, b, 0, 0, 0)
		if r > 0 && p.copyout(a, 0, uint64(r)) < 0 {
			return -14
		}
		return r
	case 26:
		return p.files(34, 0, 1<<60|26, uint64(uint32(a)), 0)
	case 27:
		length := p.path(b)
		if length < 0 {
			return length
		}
		return p.files(34, uint64(uint32(a)), 1<<60|27, uint64(uint32(c)), uint64(length))
	case 28:
		return p.files(34, uint64(uint32(a)), 1<<60|28, uint64(uint32(b)), 0)
	case 19:
		// High flag bits are internal to the resident gate.
		if b>>32 != 0 {
			return -22
		}
		return p.files(34, a, b, 0, 0)
	case 20:
		return p.files(35, a, 0, 0, 0)
	case 21:
		if b != 2 {
			if p[1] == 62 {
				if p.copyin(d, 0, 12) < 0 {
					return -14
				}
				p.set(8, p.word(4))
			} else if p.copyin(d, 0, 16) < 0 {
				return -14
			}
		}
		return p.files(36, a, b, c, 0)
	case 22:
		return p.epollWait(t, a, b, c, d, e, f)
	case 23:
		return p.files(10, a, 0, 0, 0)
	case 24:
		return p.files(10, a, b, c, 1)
	case 25:
		if b >= 5 && b <= 7 || b >= 36 && b <= 38 {
			return p.lock(t, a, b, c, false)
		}
		return p.files(11, a, b, c, 0)
	case 29:
		if b >= 0x8910 && b <= 0x895f || b == 0x890b || b == 0x890c {
			return p.socketIOCTL(t, a, b, c)
		}
		return p.ioctl(a, b, c)
	case 194:
		return p.shmget(t, a, b, c)
	case 195:
		return p.shmctl(t, a, b, c)
	case 196:
		return p.shmat(t, a, b, c)
	case 197:
		return p.shmdt(t, a)
	case 198, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 242, 243, 269:
		return p.socket(t, n, a, b, c, d, e, f)
	case 116:
		return p.klog(t, a, b, c)
	case 277:
		return p.seccomp(t, uint64(uint32(a)), uint64(uint32(b)), c)
	case 167:
		return p.prctl(t, a, b, c, d, e)
	case 216:
		return p.remap(t.shared(), a, b, c, d, e)
	case 217, 218: // add_key, request_key
		return -13
	case 219:
		return t.emptyRing(uint32(a), b)
	case 436:
		if a > b || c&^6 != 0 {
			return -22
		}
		for fd := a; fd <= b && fd < 128; fd++ {
			if c&4 != 0 {
				p.files(11, fd, 2, 1, 0)
			} else {
				p.files(2, fd, 0, 0, 0)
			}
		}
		return 0
	case 32:
		return p.lock(t, a, b, 0, true)
	case 76:
		return p.splice(t, a, b, c, d, e, f)
	case 285:
		return p.copyRange(p.groupSlot(t), a, b, c, d, e, f)
	case 71:
		return p.sendfile(a, b, c, d)
	case 102:
		return p.alarmTimer(t, a, 0, b)
	case 103:
		return p.alarmTimer(t, a, b, c)
	case 114:
		if a > 7 {
			return -22
		}
		if b == 0 {
			return 0
		}
		return p.timespec(b, 1)
	case 137:
		return p.timedSignal(t, a, b, c, d)
	case 140, 141:
		mode, value := uint64(0), uint64(0)
		if n == 140 {
			mode = 1
			if t.euid == 0 && t.capBound&(1<<23) != 0 {
				mode = 2
			}
			limit := t.shared().soft[13]
			if limit > 40 {
				limit = 40
			}
			value = limit<<32 | uint64(uint32(c))
		}
		return p.proc(24, mode, uint64(uint32(a)), uint64(uint32(b)), value)
	case 142:
		return p.reboot(t, a, b, c)
	case 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 158, 159:
		return p.credentialsCall(t, n, a, b, c)
	case 163:
		return p.rlimit(t, 0, a, 0, b)
	case 164:
		return p.rlimit(t, 0, a, b, 0)
	case 261:
		return p.rlimit(t, a, b, c, d)
	case 179:
		return p.sysinfo(a)
	case 428, 429, 430, 431, 432, 433, 442:
		return p.mountAPI(t, n, a, b, c, d, e)
	case 39, 40:
		return p.mount(n, a, b, c, d, e)
	case 46:
		if liveViews == 0 {
			return p.fsops(n, a, b, c, d, e, f)
		}
		return p.resizeFile(a, b)
	case 47:
		return p.allocateFile(a, b, c, d)
	case 49, 51:
		if n == 51 && (t.euid != 0 || t.capBound&(1<<18) == 0) {
			return -1
		}
		k := p.path(a)
		if k < 0 {
			return k
		}
		if n == 51 {
			return p.files(29, uint64(k), 0, 0, 0)
		}
		return p.files(12, uint64(k), 0, 0, 0)
	case 56:
		return p.openAt(t, a, b, c, d)
	case 57:
		return p.files(2, a, 0, 0, 0)
	case 58: // vhangup
		if t.euid != 0 || t.capBound&(1<<26) == 0 { // CAP_SYS_TTY_CONFIG
			return -1
		}
		r := p.files(22, 0, 0x5437, 0, 1)
		if r <= 0 {
			return r
		}
		// The controlling session leader's process group is named by
		// the SID, even if a different job currently has the foreground.
		p.proc(11, p[25], 1, 1, 0)
		p.proc(11, p[25], 18, 1, 0)
		return 0
	case 59:
		r := p.files(20, b, 0, 0, 0)
		if r < 0 {
			return r
		}
		p.set(0, uint64(r))
		if p.copyout(a, 0, 8) < 0 {
			p.files(2, uint64(uint32(r)), 0, 0, 0)
			p.files(2, uint64(r)>>32, 0, 0, 0)
			return -14
		}
		return 0
	case 61:
		return p.getdents(a, b, c)
	case 62:
		return p.files(5, a, b, c, 0)
	case 63, 64, 65, 66, 67, 68, 69, 70, 286, 287:
		return p.fileTransfer(p.groupSlot(t), n, a, b, c, d, f)
	case 74:
		if c != 8 || d & ^uint64(0x80800) != 0 {
			return -22
		}
		if p.copyin(b, 0, 8) < 0 {
			return -14
		}
		return p.files(59, uint64(int32(a)), p.word(0), d, 0)
	case 84:
		return p.syncRange(p.groupSlot(t), a, b, c, d)
	case 81, 82, 83:
		if n != 81 && p.files(17, a, 0, 0, 0) < 0 {
			return -9
		}
		if r := p.syncViews(p.groupSlot(t), 0, userLimit); r < 0 {
			return r
		}
		if p[493] == 1 && p[22] != 0 && !traceAll && t.filter == 0 {
			r := p.core(19, 1, p[22], 0, 0)
			if r > 0 {
				t.flushTicket = uint64(r)
			}
			return r
		}
		return p.core(19, 0, 0, 0, 0)
	case 90:
		return p.capget(a, b)
	case 275:
		return p.schedAttr(int32(a), b, uint32(c), uint32(d))
	case 120, 127:
		return p.schedPolicy(int32(a), n == 127, b)
	case 125, 126:
		return schedPriorityBound(int32(a), n == 125)
	case 121:
		return p.schedParam(int32(a), b)
	case 95:
		return p.waitid(t, a, b, c, d, e)
	case 153:
		return p.times(t, a)
	case 165:
		return p.rusage(t, a, b)
	case 457, 458:
		return p.mountInfo(n, a, b, c, uint64(uint32(d)))
	case 425:
		return p.ringSetup(t, uint64(uint32(a)), b)
	case 426:
		return p.ringEnter(t, uint64(uint32(a)), uint64(uint32(b)), uint64(uint32(c)), uint64(uint32(d)), e, f)
	case 424:
		return p.pidfdSignal(a, b, c, d)
	case 434:
		return p.files(39, uint64(uint32(a)), b, 0, 0)
	case 96:
		t.tid, t.clearTid = a, a
		return int64(p[22])
	case 98:
		return p.futex(t, a, b, c, d, e, f)
	case 122:
		return p.setAffinity(t, int32(a), uint64(uint32(b)), c)
	case 123:
		return p.schedAffinity(int32(a), uint64(uint32(b)), c)
	case 293:
		return p.rseqCall(t, a, uint32(b), uint32(c), uint32(d))
	case 283: // Linux private expedited membarrier
		if b != 0 {
			return -22
		}
		switch a {
		case 0:
			return 8 | 16
		case 8, 16:
			owner := t.shared()
			if a == 8 && !owner.privateBarrier {
				return -1 // EPERM until registration in this address space.
			}
			if a == 16 && owner.privateBarrier {
				return 0
			}
			// The service gate drains this address space and keeps it
			// sealed until the policy call releases the new state.
			if p.parallelActive() {
				if rc := p.core(20, 14, 0, 0, 0); rc != 0 {
					return rc
				}
			}
			owner.privateBarrier = true
			return 0
		}
		return -22
	case 99:
		if b != 24 {
			return -22
		}
		t.robust = a
		return 0
	case 113:
		return p.clock(a, b, false)
	case 134:
		return p.sigaction(t, a, b, c, d)
	case 135:
		return p.sigmask(t, a, b, c, d)
	case 72:
		return p.select6(t, a, b, c, d, e, f)
	case 73:
		return p.poll(t, a, b, c, d, e)
	case 101:
		return p.sleep(t, 1, 0, a, b)
	case 115:
		return p.sleep(t, a, b, c, d)
	case 435:
		return p.clone3(t, a, b)
	case 124, 129, 130, 131, 154, 155, 156, 157, 220, 221, 260, 281:
		return p.process(t, n, a, b, c, d, e)
	case 132:
		return p.sigalt(t, a, b)
	case 133:
		if b != 8 {
			return -22
		}
		if !t.hasMask {
			if p.copyin(a, 0, 8) < 0 {
				return -14
			}
			t.savedMask = t.sigmask
			t.hasMask = true
			t.sigmask = p.word(0) &^ ((1 << 8) | (1 << 18))
		}
		r := p.park(t)
		if !t.blocked {
			t.restoreMask()
		}
		return r
	case 136:
		if b != 8 {
			return -22
		}
		p.proc(12, ^uint64(0), 1, 0, 0)
		p.set(0, p[8]&t.sigmask)
		return p.copyout(a, 0, 8)
	case 139:
		return p.sigreturn(t)
	case 160:
		return p.uname(a)
	case 161, 162:
		if b > 64 {
			return -22
		}
		if p.copyin(a, 0, b) < 0 {
			return -14
		}
		return p.files(26, n-161, 1, b, 0)
	case 166:
		prev := t.mask
		t.mask = a & 0777
		return int64(prev)
	case 168:
		return p.getCPU(a, b)
	case 169:
		return p.clock(0, a, true)
	case 172:
		return int64(p.getpid(t))
	case 178:
		return int64(p[22])
	case 173:
		return int64(p[23])
	case 174:
		return int64(t.uid)
	case 175:
		return int64(t.euid)
	case 176:
		return int64(t.gid)
	case 177:
		return int64(t.egid)
	case 214:
		return p.heap(t.shared(), a)
	case 215:
		return p.unmapViews(p.groupSlot(t), a, b)
	case 222:
		return p.mmapFile(t.shared(), a, b, c, d, e, f)
	case 226:
		if traceAll {
			p.trace(1016, a, b, c)
		}
		return p.protectViews(p.groupSlot(t), a, b, c)
	case 223:
		if int64(c) < 0 || d > 5 {
			return -22
		}
		if p.files(17, a, 0, 0, 0) < 0 {
			return -9
		}
		return 0
	case 227:
		if a&4095 != 0 || a >= userLimit || b > userLimit-a || c&^7 != 0 || c&5 == 5 {
			return -22
		}
		if b == 0 {
			return 0
		}
		if r := p.core(23, a, round(b), 0, 0); r < 0 {
			return -12
		}
		if c&2 != 0 && memoryLocks[p.groupSlot(t)].overlaps(a, a+round(b)) {
			return -16
		}
		if r := p.syncViews(p.groupSlot(t), a, a+round(b)); r < 0 {
			return r
		}
		if c&4 != 0 {
			return p.core(19, 0, 0, 0, 0)
		}
		return 0
	case 228, 229, 230, 231, 284:
		return p.lockPages(t, n, a, b, c)
	case 232:
		return p.mincore(a, b, c)
	case 233:
		if a&4095 != 0 || a >= userLimit || b > userLimit-a {
			return -22
		}
		switch c {
		case 0, 1, 2, 3, 4, 8, 14, 15, 16, 17:
			if b == 0 {
				return 0
			}
			if (c == 4 || c == 8) && memoryLocks[p.groupSlot(t)].overlaps(a, a+round(b)) {
				return -22
			}
			if c == 8 {
				return p.core(23, a, round(b), 8, 0)
			}
			mode := uint64(0)
			if c == 4 {
				mode = 4
			}
			if r := p.core(23, a, round(b), mode, 0); r < 0 {
				return -12
			}
			return 0
		}
		return -22
	case 258, 259:
		if p[1] != 243 {
			return -38
		}
		if n == 258 {
			return p.hwprobe(a, b, c, d, e)
		}
		if c&^1 != 0 {
			return -22
		}
		return p.core(27, 4, c, 0, 0)
	case 278:
		if c&^7 != 0 {
			return -22
		}
		if b > p[3] {
			b = p[3]
		}
		r := p.core(10, 0, b, 0, 0)
		if r > 0 && p.copyout(a, 0, uint64(r)) < 0 {
			return -14
		}
		return r
	}
	return -38
}
