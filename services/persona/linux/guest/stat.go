package guest

// The resident loan starts at a page boundary. Only its address must be
// aligned for word stores; the caller's destination is handled by copyout.
// Unreported fields, including nanoseconds and padding, must be zero.
func (b elfBuffer) packStat(p *[512]uint64, extended bool) uint64 {
	if b.p == nil || uintptr(b.p)&7 != 0 {
		return 0
	}
	ino, mode, size, uid, gid, links, blocks, dev := p[8], p[9], p[10], p[11], p[12], p[13], p[14], p[18]
	length := uint64(128)
	if extended {
		length = 256
	} else if p[1] == 62 {
		length = 144
	}
	for i := uint64(0); i < length; i += 8 {
		b.word(i, 0)
	}
	if extended {
		b.word(0, 0x7ff|4096<<32)
		b.word(16, links|uid<<32)
		b.word(24, gid|mode<<32)
		b.word(32, ino)
		b.word(40, size)
		b.word(48, blocks)
		b.word(64, p[15])
		b.word(96, p[17])
		b.word(112, p[16])
		b.word(128, (dev>>8)&4095|((dev&255)|((dev>>12)&0xfffff00))<<32)
		b.word(136, 1<<32)
	} else {
		if ino >= 1<<40 {
			b.word(0, 2)
		} else {
			b.word(0, 1)
		}
		b.word(8, ino)
		if p[1] == 62 {
			b.word(16, links)
			b.word(24, mode|uid<<32)
			b.word(32, gid)
			b.word(40, dev)
		} else {
			b.word(16, mode|links<<32)
			b.word(24, uid|gid<<32)
			b.word(32, dev)
		}
		b.word(48, size)
		b.word(56, 4096)
		b.word(64, blocks)
		b.word(72, p[15])
		b.word(88, p[16])
		b.word(104, p[17])
	}
	return length
}
