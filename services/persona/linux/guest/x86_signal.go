//go:build glendaguest

package guest

// A Linux x86-64 rt_sigframe begins with a return address, then the
// kernel ucontext (including its 8-byte signal mask) and siginfo.
// Leave the interrupted function's 128-byte red zone untouched. At handler
// entry RSP+8 is 64-byte aligned so the saved xstate is aligned too.
const (
	x86UC        = 8
	x86MC        = x86UC + 40
	x86Mask      = x86MC + 256
	x86Info      = x86Mask + 8
	x86FP        = 456
	x86StateSize = 832 // FXSAVE, XSAVE header, upper halves of YMM0..15
	x86Frame     = x86FP + x86StateSize + 8
)

var x86SigRegs = [...]uint64{x8, x9, x10, x11, x12, x13, x14, x15, xDI, xSI, xBP, xBX, xDX, xAX, xCX, xSP}

func (p *page) x86Handler(t *task, sig, sender, fault, top, mask uint64, info *syscallTrap) uint64 {
	act := t.shared().actions[sig]
	if top == p[xSP] {
		if top < 128 {
			return p.exit(t, 11)
		}
		top -= 128
	}
	if top < x86Frame+8 || top >= elfLimit {
		return p.exit(t, 11)
	}
	sp := (top-x86Frame)&^uint64(63) - 8
	p.zero(x86Frame)
	restorer := uint64(returnPage)
	if act[1]&0x04000000 != 0 && act[2] != 0 {
		restorer = act[2]
	}
	p.set(0, restorer)
	p.set(x86UC, 7) // UC_FP_XSTATE | UC_SIGCONTEXT_SS | UC_STRICT_RESTORE_SS
	p.set(x86UC+16, t.altStack)
	if t.altSize == 0 {
		p.set(x86UC+24, 2)
	} else if p[xSP] > t.altStack && p[xSP] <= t.altStack+t.altSize {
		p.set(x86UC+24, 1)
	}
	p.set(x86UC+32, t.altSize)
	for i, r := range x86SigRegs {
		p.set(x86MC+uint64(i)*8, p[r])
	}
	p.set(x86MC+128, p[64])
	p.set(x86MC+136, p[66])
	p.set(x86MC+144, 0x1b<<48|0x23)
	p.set(x86MC+168, mask)
	p.set(x86MC+176, fault)
	p.set(x86MC+184, sp+x86FP)
	p.set(x86Mask, mask)
	p.set(x86Info, sig)
	p.set(x86Info+16, sender)
	if info != nil {
		p.syscallInfo(x86Info, info)
	}
	if fault != 0 {
		p.set(x86Info+8, 1)
		p.set(x86Info+16, fault)
	}
	for i := uint64(0); i < 52; i++ {
		p.set(x86FP+i*8, p[69+i])
	}
	p.set(x86FP+464, (x86StateSize+4)<<32|0x46505853)
	p.set(x86FP+472, 7)
	p.set(x86FP+480, x86StateSize)
	p.set(x86FP+512, p[68]&7)
	for i := uint64(0); i < 32; i++ {
		p.set(x86FP+576+i*8, p[256+i])
	}
	p.set(x86FP+x86StateSize, 0x46505845)
	if p.copyout(sp, 0, x86Frame) < 0 {
		return p.exit(t, 11)
	}
	t.enterSignal(sig, act)
	p[xAX], p[xDI], p[xSI], p[xDX] = 0, sig, sp+x86Info, sp+x86UC
	p[xSP], p[64] = sp, act[0]
	p[66] &^= 0x500 // clear TF and DF on signal entry
	p.trace(1012, sig, sp, act[0])
	return 0
}

func (p *page) x86Sigreturn(t *task) int64 {
	// RET has already popped the restorer address.
	if p[xSP] < 8 || p.copyin(p[xSP]-8, 0, x86Info) < 0 {
		return -14
	}
	fp := p.word(x86MC + 184)
	if p.word(x86MC+128) >= elfLimit || p.word(x86MC+120) >= elfLimit {
		return -14
	}
	state := uint64(0)
	if fp != 0 {
		if p.copyin(fp, x86FP, 512) < 0 {
			return -14
		}
		state = 3
		if uint32(p.word(x86FP+464)) == 0x46505853 {
			if p.word(x86FP+464)>>32 != x86StateSize+4 ||
				p.copyin(fp+512, x86FP+512, x86StateSize-512+4) < 0 ||
				uint32(p.word(x86FP+x86StateSize)) != 0x46505845 {
				return -14
			}
			state = p.word(x86FP + 512)
			if state&^7 != 0 || p.word(x86FP+520) != 0 {
				return -22
			}
		}
	}
	if state&3 != 0 {
		for i := uint64(0); i < 52; i++ {
			p[69+i] = p.word(x86FP + i*8)
		}
	}
	if state&4 != 0 {
		for i := uint64(0); i < 32; i++ {
			p[256+i] = p.word(x86FP + 576 + i*8)
		}
	}
	p[68] = state
	for i, r := range x86SigRegs {
		p[r] = p.word(x86MC + uint64(i)*8)
	}
	p[64], p[66] = p.word(x86MC+128), p.word(x86MC+136)
	t.sigmask = p.word(x86Mask) &^ ((1 << 8) | (1 << 18))
	t.returning = true
	return int64(p[xAX])
}
