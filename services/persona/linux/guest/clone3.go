//go:build glendaguest

package guest

const cloneClearSighand = uint64(1 << 32)

type cloneRequest struct {
	flags, stack, parent, tls, child uint64
}

// Linux clone_args versions 0..2 end at 64, 80 and 88 bytes. Missing
// fields are zero and future extensions are accepted only when zero.
func (p *page) cloneArgs(addr, size uint64, r *cloneRequest) int64 {
	if size < 64 {
		return -22
	}
	if size > 4096 {
		return -7
	}
	if addr == 0 || addr > userLimit-size {
		return -14
	}
	p.zero(88)
	if p.copyin(addr, 0, size) < 0 {
		return -14
	}
	for i := uint64(88); i < size; i++ {
		if p.get(i) != 0 {
			return -7
		}
	}
	flags, signal := p.word(0), p.word(32)
	const thread = 0x10000
	if flags&0x4000ff != 0 || signal > 64 || flags&(thread|0x8000) != 0 && signal != 0 || flags&cloneClearSighand != 0 && flags&0x800 != 0 {
		return -22
	}
	if p.word(72) > 32 || (p.word(64) == 0) != (p.word(72) == 0) {
		return -22
	}
	if p.word(72) != 0 || flags&0x200000000 != 0 {
		return -38
	}
	stack, n := p.word(40), p.word(48)
	if (stack == 0) != (n == 0) || stack >= userLimit || n > userLimit-stack {
		return -22
	}
	parent := p.word(24)
	if flags&0x1000 != 0 {
		if flags&0x100000 != 0 || flags&thread != 0 {
			return -38
		}
		parent = p.word(8)
	}
	// clone3 separates exit_signal from flags. In particular CLONE_NEWTIME
	// must never be mistaken for the low byte of legacy clone's signal.
	const vm = 0x100
	const shared = vm | 0x200 | 0x400 | 0x800 | thread
	const tid = 0x80000 | 0x100000 | 0x200000 | 0x1000000
	if flags&thread != 0 {
		if flags&0x800 == 0 || flags&vm == 0 || stack == 0 {
			return -22
		}
		if flags&shared != shared || flags&^(uint64(shared)|tid|0x40000) != 0 {
			return -38
		}
	} else {
		if flags&0x800 != 0 && flags&vm == 0 {
			return -22
		}
		if flags&^(cloneClearSighand|vm|0x4000|0x1000|tid) != 0 || flags&vm != 0 && flags&0x4000 == 0 {
			return -38
		}
	}
	*r = cloneRequest{flags | signal, stack + n, parent, p.word(56), p.word(16)}
	return 0
}

func (p *page) clone3(t *task, addr, size uint64) int64 {
	var r cloneRequest
	if rc := p.cloneArgs(addr, size, &r); rc < 0 {
		return rc
	}
	return p.cloneTask(t, r.flags&^cloneClearSighand, r.stack, r.parent, r.tls, r.child, r.flags&cloneClearSighand != 0)
}
