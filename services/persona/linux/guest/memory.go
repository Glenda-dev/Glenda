//go:build glendaguest

package guest

func (p *page) heap(t *task, addr uint64) int64 {
	old, next := round(t.brk), round(addr)
	if addr < heapStart || addr > heapStart+(64<<20) {
		return int64(t.brk)
	}
	if next > old && p.core(1, old, next-old, 3, 0) < 0 {
		return int64(t.brk)
	}
	if next < old && p.core(2, next, old-next, 0, 0) < 0 {
		return int64(t.brk)
	}
	t.brk = addr
	return int64(addr)
}

func (p *page) mmapFile(t *task, addr, n, prot, flags, fd, offset uint64) int64 {
	if n == 0 || n > 160<<30 || offset&4095 != 0 || (flags&3) != 1 && (flags&3) != 2 {
		return -22
	}
	if prot&6 == 6 {
		return -13
	}
	fixed, anon := flags&0x10 != 0, flags&0x20 != 0
	size := round(n)
	replace := uint64(0)
	if !fixed && flags&0x100000 == 0 {
		if addr == 0 {
			addr = t.mmap
		}
		va := p.core(6, addr&^4095, size, 0x3000000000, 0)
		if va < 0 {
			va = p.core(6, mmapStart, size, 0x3000000000, 0)
		}
		if va < 0 {
			return va
		}
		addr = uint64(va)
		t.mmap = addr + size
	} else if fixed {
		replace = 1
	}
	mode := prot
	if !anon {
		if offset > ^uint64(0)-size {
			return -75
		}
		if flags&1 != 0 && prot&2 != 0 {
			return -95
		}
		if p.files(17, fd, 0, 0, 0) != 2 {
			return -9
		}
		mode = 3
	}
	if r := p.core(1, addr, size, mode, replace); r < 0 {
		return r
	}
	if !anon {
		for pos := uint64(0); pos < size; {
			count := size - pos
			if count > p[3] {
				count = p[3]
			}
			r := p.files(18, fd, count, offset+pos, 0)
			if r < 0 || p.copyout(addr+pos, 0, uint64(r)) < 0 {
				p.core(2, addr, size, 0, 0)
				if r < 0 {
					return r
				}
				return -14
			}
			if uint64(r) < count {
				break
			}
			pos += count
		}
		if r := p.core(3, addr, size, prot, 0); r < 0 {
			p.core(2, addr, size, 0, 0)
			return r
		}
	}
	return int64(addr)
}

// Private mapping resize for malloc. Keep the old mapping live until the
// destination and all copies have succeeded. Mixed protections cannot be
// collapsed into one mapping.
func (p *page) remap(t *task, old, oldSize, size, flags, dest uint64) int64 {
	if old&4095 != 0 || oldSize == 0 || size == 0 || flags&^1 != 0 {
		return -22
	}
	if oldSize > 8<<30 || size > 8<<30 {
		return -12
	}
	oldSize, size = round(oldSize), round(size)
	prot := p.core(23, old, 0, 0, 0)
	if prot < 0 {
		return prot
	}
	for i := uint64(4096); i < oldSize; i += 4096 {
		if p.core(23, old+i, 0, 0, 0) != prot {
			return -14
		}
	}
	if size < oldSize {
		if r := p.core(2, old+size, oldSize-size, 0, 0); r < 0 {
			return r
		}
		return int64(old)
	}
	if size == oldSize || p.core(1, old+oldSize, size-oldSize, uint64(prot), 0) == 0 {
		if old+size > t.mmap && old < t.mmap {
			t.mmap = old + size
		}
		return int64(old)
	}
	if flags&1 == 0 || prot&1 == 0 {
		return -12
	}
	r := p.mmapFile(t, 0, size, 3, 0x22, ^uint64(0), 0)
	if r < 0 {
		return r
	}
	dest = uint64(r)
	for i := uint64(0); i < oldSize; {
		n := oldSize - i
		if n > p[3] {
			n = p[3]
		}
		if p.copyin(old+i, 0, n) < 0 || p.copyout(dest+i, 0, n) < 0 {
			p.core(2, dest, size, 0, 0)
			return -14
		}
		i += n
	}
	if prot != 3 && p.core(3, dest, size, uint64(prot), 0) < 0 {
		p.core(2, dest, size, 0, 0)
		return -12
	}
	if p.core(2, old, oldSize, 0, 0) < 0 {
		return -14
	}
	return r
}
