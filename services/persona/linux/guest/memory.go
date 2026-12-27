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
	if next > old {
		owner := p.groupSlot(&tasks[p[21]])
		if p.lockMapping(owner, old, next-old, 0, false) < 0 || p.core(1, old, next-old, 3, 0) < 0 {
			return int64(t.brk)
		}
		if p.lockMapping(owner, old, next-old, 0, true) < 0 {
			p.core(2, old, next-old, 0, 0)
			return int64(t.brk)
		}
	}
	if next < old && p.unmapViews(p.groupSlot(&tasks[p[21]]), next, old-next) < 0 {
		return int64(t.brk)
	}
	t.brk = addr
	return int64(addr)
}

func (p *page) mmapFile(t *task, addr, n, prot, flags, fd, offset uint64) int64 {
	return p.mapRegion(t, addr, n, prot, flags, fd, offset, false)
}

func (p *page) mapRegion(t *task, addr, n, prot, flags, fd, offset uint64, moving bool) int64 {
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
	if !moving {
		if rc := p.lockMapping(owner, addr, size, flags, false); rc < 0 {
			return rc
		}
	}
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
		if p[31] != 0 && holds[hold].inode == p[31] {
			result := p.fabricMap(t, fd, addr, n, prot, flags, offset, moving)
			p.putHold(hold)
			return result
		}
		replace |= 2
	}
	if fixed || shared {
		if r := p.beforeCut(owner, addr, addr+size, need); r < 0 {
			p.putHold(hold)
			return r
		}
	}
	// Keep ordinary access checks and the actual pread for every
	// mapping, including a repeat of an earlier private file view.
	staging := !anon && !shared && (prot == 1 || prot == 5)
	if staging {
		replace |= 4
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
			if staging {
				p[16], p[17], p[18] = ^uint64(0x474d4150), 0, 0
			}
			r := p.files(18, fd, count, offset+pos, 0)
			hint, version := populate, uint64(0)
			if staging && r >= 4096 && p[18] == ^uint64(0x46504147) && p[16] > 0 && p[16] < 1<<24 && (offset+pos+count)>>12 <= 1<<32 {
				// The high byte distinguishes this internal operation from
				// shared-view writes. Only ext4 returns the inode generation
				// and validated inode checksum in word 17.
				hint = (0xa0|prot)<<56 | ((offset+pos)>>12)<<24 | p[16]
				version = p[17]
			}
			if staging {
				// Consume on success, fallback and error, including tmpfs.
				p[16], p[17], p[18] = 0, 0, 0
			}
			if r < 0 || p.core(4, addr+pos, version, uint64(r), hint) < 0 {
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
	if !moving {
		if rc := p.lockMapping(owner, addr, size, flags, true); rc < 0 {
			return rc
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
	s := &memoryLocks[owner]
	locked := s.overlaps(old, old+oldSize)
	if locked && !s.contains(old, old+oldSize) {
		return -14
	}
	if size < oldSize {
		if r := p.unmapViews(owner, old+size, oldSize-size); r < 0 {
			return r
		}
		return int64(old)
	}
	if locked && size > oldSize && s.pages+((size-oldSize)>>12) > t.lockBudget() {
		return -11
	}
	if size == oldSize || p.core(1, old+oldSize, size-oldSize, uint64(prot), 0) == 0 {
		if locked && size > oldSize {
			if rc := p.lockMapping(owner, old+oldSize, size-oldSize, mapLocked, true); rc < 0 {
				return rc
			}
		}
		if old+size > t.mmap && old < t.mmap {
			t.mmap = old + size
		}
		return int64(old)
	}
	if flags&1 == 0 || prot&1 == 0 {
		return -12
	}
	// Moving an existing mapping transfers its lock, without charging a
	// second temporary copy against RLIMIT_MEMLOCK.
	r := p.mapRegion(t, 0, size, 3, 0x22, ^uint64(0), 0, true)
	if r < 0 {
		return r
	}
	dest = uint64(r)
	if locked && !s.canMove(old, old+oldSize, dest, dest+size) {
		p.core(2, dest, size, 0, 0)
		return -12
	}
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
	if locked {
		prev := s.pages
		s.edit(old, old+oldSize, false, true, 0)
		s.edit(dest, dest+size, true, true, ^uint64(0))
		if rc := p.publishLocks(s, prev); rc < 0 {
			return rc
		}
	}
	p.cutRings(owner, old, old+oldSize)
	return r
}
