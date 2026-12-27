//go:build glendaguest

package guest

// This RX page invokes rt_sigreturn for the target ABI.
const returnPage = 0x3ffffe0000

func (p *page) trampoline() int64 {
	if r := p.core(1, returnPage, 4096, 3, 0); r < 0 {
		return r
	}
	if p[1] == 62 {
		p.set(0, 0xcc050f0000000fb8) // mov eax,15; syscall; int3
	} else if p[1] == 183 {
		p.set(0, 0xd4000001d2801168)
	} else if p[1] == 258 {
		p.set(0, 0x002b000003822c0b) // li.w a7,139; syscall 0
	} else {
		p.set(0, 0x0000007308b00893)
	}
	if p.copyout(returnPage, 0, 8) < 0 {
		return -14
	}
	return p.core(3, returnPage, 4096, 5, 0)
}

// A missing or older provider never authorizes a longer idle interval.
func (p *page) terminalSignals() bool {
	p[8] = 0
	s := uint64(p.call(10, 5, 0, 0, 0, 0))
	if int64(s) > 0 {
		p.proc(11, s>>32, s&0xffffffff, 1, 0)
	}
	return s == 0 && p[8] == 1
}

func (p *page) signals(t *task) uint64 {
	if t.alarm != 0 && p.now() >= t.alarm {
		p.proc(11, p[22], 14, 0, 0)
		if t.alarmPeriod == 0 {
			t.alarm = 0
		} else {
			t.alarm += t.alarmPeriod
		}
	}
	for {
		s := p.proc(12, t.sigmask, 0, 0, 0)
		if s <= 0 {
			return 0
		}
		sig := uint64(s)
		h := t.shared().actions[sig][0]
		if h == 1 {
			continue
		}
		if h == 0 {
			if sig == 17 || sig == 18 || sig == 23 || sig == 28 {
				continue
			}
			if p[22] == 1 && sig != 9 && sig != 19 && sig != 11 {
				continue
			}
			if sig >= 19 && sig <= 22 {
				p.proc(14, sig, 0, 0, 0)
				return p.schedule()
			}
			return p.exit(t, sig)
		}
		return p.handler(t, sig, p[9], 0)
	}
}

func (p *page) handler(t *task, sig, sender, fault uint64) uint64 {
	return p.signalFrame(t, sig, sender, fault, nil)
}

func (p *page) signalFrame(t *task, sig, sender, fault uint64, info *syscallTrap) uint64 {
	if !p.rseqResume(t) {
		return p.rseqFault(t)
	}
	return p.writeSignalFrame(t, sig, sender, fault, info)
}

func (p *page) writeSignalFrame(t *task, sig, sender, fault uint64, info *syscallTrap) uint64 {
	act := t.shared().actions[sig]
	spreg := p.spreg()
	top := p[spreg]
	if act[1]&0x08000000 != 0 && t.altSize != 0 && (top <= t.altStack || top > t.altStack+t.altSize) {
		top = t.altStack + t.altSize
	}
	length := uint64(1088)
	if p[1] == 183 {
		length = 4688
	} else if p[1] == 258 {
		length = p.loongSignalSize()
	}
	sp := (top - length) &^ 15
	if p[1] == 258 && p[255] != 0 && sp&16 == 0 {
		// The first LASX register follows a 16-byte sctx_info header.
		// The data at sp + 592 needs 32-byte alignment.
		sp -= 16
	}
	// Interrupted calls were left at the trapping instruction so the same
	// register file can restart after the handler where SA_RESTART applies.
	if t.blocked {
		p.interruptWait(t)
		if act[1]&0x10000000 == 0 || t.waitnr == 4 || t.waitnr == 426 || t.waitnr == 73 || t.waitnr == 72 || t.waitnr == 101 || t.waitnr == 115 || t.waitnr == 133 || t.waitnr == 22 || t.waitnr == x86Legacy+7 || t.waitnr == x86Legacy+23 || t.waitnr == x86Legacy+34 {
			if p[1] == 62 {
				p[64] += 2
			} else {
				p[64] += 4
			}
			p[p.argreg()] = ^uint64(3)
			if t.waitnr == 426 {
				if t.ringDone != 0 {
					p[p.argreg()] = t.ringDone
				}
				t.ringWait, t.ringDone = 0, 0
			}
			if t.waitnr == 4 {
				if t.aioDone != 0 {
					p[p.argreg()] = t.aioDone
				}
				t.aioWait, t.aioDone = 0, 0
			}
			t.deadline = 0
		}
		t.blocked = false
	}
	mask := t.sigmask
	if t.hasMask {
		mask = t.savedMask
		t.hasMask = false
	}
	if p[1] == 62 {
		return p.x86Handler(t, sig, sender, fault, top, mask, info)
	}
	p.zero(length)
	p.set(0, sig)
	p.set(16, sender)
	if info != nil {
		p.syscallInfo(0, info)
	}
	if fault != 0 {
		p.set(8, 1)
		p.set(16, fault)
	}
	p.set(144, t.altStack)
	if t.altSize == 0 {
		p.set(152, 2)
	}
	p.set(160, t.altSize)
	p.set(168, mask)
	if p[1] == 183 {
		p.set(304, fault)
		for i := uint64(0); i < 32; i++ {
			p.set(312+i*8, p[32+i])
		}
		p.set(568, p[64])
		p.set(576, p[66])
		p.set(592, 528<<32|0x46508001)
		p.set(600, p[68])
		for i := uint64(0); i < 64; i++ {
			p.set(608+i*8, p[69+i])
		}
	} else if p[1] == 258 {
		// The LoongArch sigcontext extension follows PC, r0..r31 and sc_flags.
		// The overlapping FPR, LSX and LASX registers use one extension.
		p.set(304, p[64])
		for i := uint64(1); i < 32; i++ {
			p.set(312+i*8, p[32+i])
		}
		p.set(568, 1)
		p.set(576, p.loongSignalHeader())
		stride := (length - 624) / 32
		for i := uint64(0); i < 32; i++ {
			off := 592 + i*stride
			p.set(off, p[69+2*i])
			p.set(off+8, p[70+2*i])
			if p[255] != 0 {
				p.set(off+16, p[256+2*i])
				p.set(off+24, p[257+2*i])
			}
		}
		var fcc uint64
		for i := uint64(0); i < 8; i++ {
			fcc |= ((p[68] >> (32 + i)) & 1) << (i * 8)
		}
		p.set(length-32, fcc)
		p.set(length-24, p[68]&0xffffffff)
	} else {
		p.set(304, p[64])
		for i := uint64(1); i < 32; i++ {
			p.set(304+i*8, p[32+i])
		}
		for i := uint64(0); i < 32; i++ {
			p.set(560+i*8, p[69+i])
		}
		p.set(816, p[68])
	}
	if p.copyout(sp, 0, length) < 0 {
		return p.exit(t, 11)
	}
	if p[1] == 183 {
		p[62] = returnPage
		if act[1]&0x04000000 != 0 && act[2] != 0 {
			p[62] = act[2]
		}
	} else {
		p[33] = returnPage
	}
	t.enterSignal(sig, act)
	i := p.argreg()
	p[i], p[i+1], p[i+2] = sig, sp, sp+128
	p[spreg], p[64] = sp, act[0]
	p.trace(1012, sig, sp, act[0])
	return 0
}

func (t *task) enterSignal(sig uint64, act [4]uint64) {
	t.sigmask |= act[3] &^ ((1 << 8) | (1 << 18))
	if act[1]&0x40000000 == 0 {
		t.sigmask |= 1 << (sig - 1)
	}
	if act[1]&0x80000000 != 0 {
		t.shared().actions[sig] = [4]uint64{}
	}
}

func (p *page) loongSignalSize() uint64 {
	// 576-byte frame, extension header, 32 vector registers, FCC/FCSR,
	// and the terminating zero sctx_info record.
	if p[255] != 0 {
		return 1648
	}
	return 1136
}

func (p *page) loongSignalHeader() uint64 {
	if p[255] != 0 {
		return 1056<<32 | 0x41535801
	}
	return 544<<32 | 0x53580001
}

func (p *page) sigreturn(t *task) int64 {
	if p[1] == 62 {
		return p.x86Sigreturn(t)
	}
	sp := p[p.spreg()]
	size := uint64(1088)
	if p[1] == 183 {
		size = 4688
	} else if p[1] == 258 {
		size = p.loongSignalSize()
	}
	if sp&15 != 0 || p.copyin(sp, 0, size) < 0 {
		return -14
	}
	if p[1] == 183 {
		if p.word(592) != 528<<32|0x46508001 {
			return -22
		}
		for i := uint64(0); i < 32; i++ {
			p[32+i] = p.word(312 + i*8)
		}
		p[64], p[66] = p.word(568), p.word(576)
		p[68] = p.word(600)
		for i := uint64(0); i < 64; i++ {
			p[69+i] = p.word(608 + i*8)
		}
	} else if p[1] == 258 {
		if p.word(576) != p.loongSignalHeader() || p.word(size-16) != 0 || p[255] != 0 && sp&16 == 0 {
			return -22
		}
		p[64] = p.word(304)
		for i := uint64(1); i < 32; i++ {
			p[32+i] = p.word(312 + i*8)
		}
		stride := (size - 624) / 32
		for i := uint64(0); i < 32; i++ {
			off := 592 + i*stride
			p[69+2*i], p[70+2*i] = p.word(off), p.word(off+8)
			if p[255] != 0 {
				p[256+2*i], p[257+2*i] = p.word(off+16), p.word(off+24)
			}
		}
		p[65], p[68] = p[34], p.word(size-24)&0xffffffff
		fcc := p.word(size - 32)
		for i := uint64(0); i < 8; i++ {
			p[68] |= ((fcc >> (i * 8)) & 1) << (32 + i)
		}
	} else {
		p[64] = p.word(304)
		for i := uint64(1); i < 32; i++ {
			p[32+i] = p.word(304 + i*8)
		}
		for i := uint64(0); i < 32; i++ {
			p[69+i] = p.word(560 + i*8)
		}
		p[65], p[68] = p[36], p.word(816)
	}
	t.sigmask = p.word(168) &^ ((1 << 8) | (1 << 18))
	t.returning = true
	return int64(p[p.argreg()])
}

func (p *page) sigalt(t *task, a, b uint64) int64 {
	prev, size := t.altStack, t.altSize
	if a != 0 {
		if p.copyin(a, 0, 24) < 0 {
			return -14
		}
		flags := uint32(p.word(8))
		if flags == 2 {
			t.altStack, t.altSize = 0, 0
		} else {
			if flags != 0 {
				return -22
			}
			if p.word(16) < 2048 {
				return -12
			}
			t.altStack, t.altSize = p.word(0), p.word(16)
		}
	}
	if b != 0 {
		p.set(0, prev)
		p.set(8, 0)
		p.set(16, size)
		if size == 0 {
			p.set(8, 2)
		}
		return p.copyout(b, 0, 24)
	}
	return 0
}
