//go:build glendaguest

package guest

// Linux mincore returns one byte per page, including a trailing fraction.
// Copy only the initialized prefix. A later unmapped page can still fail
// after a previous span was returned to userspace.
func (p *page) mincore(addr, size, vec uint64) int64 {
	if addr&4095 != 0 {
		return -22
	}
	if addr > userLimit || size > userLimit-addr {
		return -12
	}
	pages := (size + 4095) >> 12
	if vec > userLimit || pages > userLimit-vec {
		return -14
	}
	for pages != 0 {
		n := pages
		if n > 4096 {
			n = 4096
		}
		got := p.core(23, addr, n, 2, 0)
		if got < 0 {
			return got
		}
		if got == 0 || uint64(got) > n || p.copyout(vec, 0, uint64(got)) < 0 {
			return -14
		}
		if uint64(got) != n {
			return -12
		}
		addr += n << 12
		vec += n
		pages -= n
	}
	return 0
}

func (p *page) heap(t *task, addr uint64) int64 {
	old, next := round(t.brk), round(addr)
	if addr < heapStart || addr > heapStart+(64<<20) {
		return int64(t.brk)
	}
	if next > old && p.core(1, old, next-old, 3, 0) < 0 {
		return int64(t.brk)
	}
	if next < old && p.unmapViews(p.groupSlot(&tasks[p[21]]), next, old-next) < 0 {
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
		if int64(offset) < 0 || offset+size > 1<<63 {
			return -75
		}
		kind := p.files(17, fd, 0, 0, 0)
		if kind == ringKind {
			return p.ringMap(addr, n, prot, flags, offset)
		}
		if kind != 2 {
			return -9
		}
		mode = 3
	}
	if addr&4095 != 0 || addr >= userLimit || size > userLimit-addr {
		return -22
	}
	owner := p.groupSlot(&tasks[p[21]])
	// A shared anonymous region must stay shared through fork. Allocate
	// real shared frames first, then restrict access before returning.
	sharedAnon := anon && flags&1 != 0
	if sharedAnon {
		if prot&4 != 0 {
			return -13
		}
		if prot > 3 {
			return -22
		}
		replace |= 2
		mode = 3
	}
	shared := !anon && flags&1 != 0
	need := 0
	var hold uint64
	if shared {
		if prot&4 != 0 {
			return -13
		}
		need = 1
		h := p.pinFile(fd, (prot>>1)&1)
		if h < 0 {
			return h
		}
		hold = uint64(h)
		replace |= 2
	}
	if fixed || shared {
		if r := p.beforeCut(owner, addr, addr+size, need); r < 0 {
			p.putHold(hold)
			return r
		}
	}
	if r := p.core(1, addr, size, mode, replace); r < 0 {
		p.putHold(hold)
		return r
	}
	if fixed {
		if r := p.cutViews(owner, addr, addr+size); r < 0 {
			p.core(2, addr, size, 0, 0)
			p.putHold(hold)
			return r
		}
	}
	if sharedAnon && prot != 3 {
		if r := p.core(3, addr, size, prot, 0); r < 0 {
			p.core(2, addr, size, 0, 0)
			return r
		}
	}
	if !anon {
		var populate uint64
		if shared {
			populate = 1
		}
		for pos := uint64(0); pos < size; {
			count := size - pos
			if count > p[3] {
				count = p[3]
			}
			r := p.files(18, fd, count, offset+pos, 0)
			if r < 0 || p.core(4, addr+pos, 0, uint64(r), populate) < 0 {
				p.core(2, addr, size, 0, 0)
				p.putHold(hold)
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
		if r := p.core(3, addr, size, prot, 1); r < 0 {
			p.core(2, addr, size, 0, 0)
			p.putHold(hold)
			return r
		}
	}
	if shared {
		if r := p.attachView(fileView{owner, addr, addr + size, offset, hold, prot&2 != 0}); r < 0 {
			p.core(2, addr, size, 0, 0)
			p.putHold(hold)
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
	owner := p.groupSlot(&tasks[p[21]])
	if viewCount[owner] != 0 {
		for i := range views {
			v := &views[i]
			if v.owner == owner && old < v.end && old+oldSize > v.start {
				return -95
			}
		}
	}
	prot := p.core(29, 3, old, oldSize, 0)
	if prot < 0 {
		return prot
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
