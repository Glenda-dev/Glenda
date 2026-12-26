package guest

// Validate the extent leaf even when reclamation will be deferred.
func (d region) reclaimLeaf(num, i uint64, dir bool) uint64 {
	if i == 0 || num < 12 || d.short(i+128) != 32 {
		return ioError
	}
	kind := d.short(i) & 0xf000
	if kind == directory {
		if !dir {
			return isDir
		}
		if err := d.record(num, i, region{}, 0, false); err != 0 {
			return err
		}
		if d.short(i+26) != 2 {
			return ioError
		}
	} else {
		if dir {
			return notDir
		}
		if kind != regular && kind != socketNode && kind != fifoNode && kind != symlink {
			return unsupported
		}
		if d.short(i+26) > 1 {
			return 0
		}
	}
	if d.word(i+104) != 0 || d.short(i+118) != 0 {
		return unsupported
	}
	if kind == socketNode || kind == fifoNode {
		if d.word(i+32)&0x80000 != 0 || d.word(i+28) != 0 || d.short(i+116) != 0 {
			return ioError
		}
		return 0
	}
	if kind == symlink && d.word(i+32)&0x80000 == 0 {
		return 0
	}
	return d.writableLeaf(num, i)
}

func (d region) dropLink(num, i, h, time uint64) {
	if d.short(i)&0xf000 == directory || d.short(i+26) == 1 {
		if d.refs()[num] != 0 {
			d.orphan(num, i, time)
		} else {
			d.release(num, i, h, time)
		}
	} else {
		d.set16(i+26, d.short(i+26)-1)
		d.set32(i+12, time)
		d.sealInode(num, i)
	}
}

func (d region) unlink(p *[512]uint64, i uint64, b region) uint64 {
	if p[5] > 1 {
		return invalid
	}
	e := d.record(p[4], i, b, p[6], false)
	if e >= block*d.limit() {
		return e
	}
	if e == 0 {
		return noEntry
	}
	num := d.word(e)
	child := d.inode(num)
	h := d.reclaimLeaf(num, child, p[5] == 1)
	if h >= block*d.limit() {
		return h
	}
	d.remove(p[4], i, e, d.short(child)&0xf000, p[19])
	d.dropLink(num, child, h, p[19])
	return 0
}

func (d region) dotdot(num, i uint64) uint64 {
	if i == 0 || d.short(i)&0xf000 != directory || d.word(i+32)&0x1000 != 0 {
		return 0
	}
	pos := d.extent(num, i, 0)
	if pos == 0 || pos == ioError || !d.validDirectoryBlock(num, i, pos, 0) ||
		d.word(pos) != num || d.short(pos+4) != 12 || d.short(pos+20) != 0x2e2e {
		return 0
	}
	return pos + 12
}

// All lookups, type checks, and ancestor traversal precede reservation.
// Once the target slot exists the remaining changes cannot fail and must
// be committed together by the grant owner.
func (d region) rename(p *[512]uint64, i uint64, b region, capacity uint64) uint64 {
	src, dst, n, m, time := p[4], p[5], p[6], p[7], p[19]
	if m == 0 || m > capacity-n {
		return invalid
	}
	name := b.slice(n)
	if !name.validName(m) {
		return invalid
	}
	e := d.record(src, i, b, n, false)
	if e >= block*d.limit() {
		return e
	}
	if e == 0 {
		return noEntry
	}
	num := d.word(e)
	child := d.inode(num)
	to := d.inode(dst)
	if child == 0 || num < 12 || to == 0 || d.short(to+26) == 0 || d.short(child+128) != 32 {
		return ioError
	}
	kind := d.short(child) & 0xf000
	if kind != regular && kind != directory && kind != socketNode && kind != fifoNode && kind != symlink {
		return unsupported
	}
	dest := d.record(dst, to, name, m, false)
	if dest >= block*d.limit() {
		return dest
	}
	var old, other, h, up uint64
	if dest != 0 {
		old = d.word(dest)
		if old == num {
			return 0
		}
		other = d.inode(old)
		h = d.reclaimLeaf(old, other, kind == directory)
		if h >= block*d.limit() {
			return h
		}
	}
	if kind == directory && src != dst {
		up = d.dotdot(num, child)
		if up == 0 || d.word(up) != src {
			return ioError
		}
		if dest == 0 && d.short(to+26) >= 65000 {
			return tooManyLinks
		}
		ancestor := dst
		for steps := 0; ancestor != 2; steps++ {
			if ancestor == num {
				return invalid
			}
			if uint64(steps) >= d.inodeCount() {
				return ioError
			}
			parent := d.dotdot(ancestor, d.inode(ancestor))
			if parent == 0 {
				return ioError
			}
			ancestor = d.word(parent)
		}
	}
	if dest == 0 {
		dest = d.record(dst, to, name, m, true)
		if dest >= block*d.limit() {
			return dest
		}
	} else {
		d.dropLink(old, other, h, time)
		if kind == directory {
			d.set16(to+26, d.short(to+26)-1)
		}
	}
	d.insert(dst, to, dest, num, kind, time, name, m)
	d.remove(src, i, e, kind, time)
	if up != 0 {
		d.set32(up, dst)
		d.sealDir(num, child, up)
	}
	d.set32(child+12, time)
	d.sealInode(num, child)
	return 0
}
