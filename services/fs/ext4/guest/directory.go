package guest

func (d region) slice(off uint64) region { return region{base: d.ptr(off)} }
func (b region) validName(n uint64) bool {
	if n == 0 || n > 255 || n == 1 && b.byteAt(0) == '.' || n == 2 && b.byteAt(0) == '.' && b.byteAt(1) == '.' {
		return false
	}
	for k := uint64(0); k < n; k++ {
		if b.byteAt(k) == 0 || b.byteAt(k) == '/' {
			return false
		}
	}
	return true
}

func (d region) sealDir(num, i, pos uint64) {
	pos = pos / block * block
	d.set32(pos+block-4, uint64(d.crc(d.inodeSeed(num, i), pos, block-12)))
	d.mark(pos)
}

func (d region) initDirBlock(pos uint64) {
	d.set16(pos+4, block-12)
	d.set32(pos+block-8, 0xde00000c)
}

func (d region) initDirectory(num, i, parent, pos uint64) {
	d.initDirBlock(pos)
	d.set32(pos, num)
	d.set16(pos+4, 12)
	d.set16(pos+6, 0x201)
	d.put(pos+8, '.')
	d.set32(pos+12, parent)
	d.set16(pos+16, block-24)
	d.set16(pos+18, 0x202)
	d.set16(pos+20, 0x2e2e)
	d.sealDir(num, i, pos)
}

// Return a record address, zero for absence, or errno. Reserving space is
// only done after all fallible checks. A zero-length query tests emptiness.
func (d region) record(num, i uint64, b region, n uint64, reserve bool) uint64 {
	if d.short(i)&0xf000 != directory {
		return notDir
	}
	if d.word(i+32)&0x1000 != 0 || d.short(i+128) != 32 {
		return unsupported
	}
	size := d.size(i)
	if size%block != 0 || size == 0 || size > block*d.limit() {
		return ioError
	}
	for base := uint64(0); base < size; base += block {
		pos := d.extent(num, i, base/block)
		if pos == ioError || pos == 0 || !d.validDirectoryBlock(num, i, pos, base) {
			return ioError
		}
		for j := uint64(0); j < block-12; {
			e := pos + j
			if j+8 > block-12 {
				return ioError
			}
			length := d.short(e + 4)
			name := uint64(d.byteAt(e + 6))
			if length < 8+name || length&3 != 0 || j+length > block-12 {
				return ioError
			}
			j += length
			if reserve {
				used := uint64(0)
				if d.word(e) != 0 {
					used = (11 + name) &^ 3
				}
				if length-used >= 8+n {
					if used != 0 {
						d.set16(e+4, used)
					}
					d.set16(e+used+4, length-used)
					return e + used
				}
				continue
			}
			if d.word(e) == 0 {
				continue
			}
			if n == 0 {
				if base != 0 || e >= pos+24 {
					return notEmpty
				}
				continue
			}
			if n != name {
				continue
			}
			k := uint64(0)
			for k < n && b.byteAt(k) == d.byteAt(e+8+k) {
				k++
			}
			if k == n {
				return e
			}
		}
	}
	if !reserve {
		return 0
	}
	h := d.writableLeaf(num, i)
	if h >= block*d.limit() {
		return h
	}
	pos := d.addBlock(num, i, h, size/block)
	if pos >= block*d.limit() {
		return pos
	}
	d.setSize(i, size+block)
	d.initDirBlock(pos)
	return pos
}

func (d region) insert(parent, i, e, num, kind, time uint64, b region, n uint64) {
	fileType := byte(1)
	if kind == directory {
		fileType = 2
		d.set16(i+26, d.short(i+26)+1)
	} else if kind == fifoNode {
		fileType = 5
	} else if kind == socketNode {
		fileType = 6
	} else if kind == symlink {
		fileType = 7
	}
	d.set32(e, num)
	d.put(e+6, byte(n))
	d.put(e+7, fileType)
	d.copyFrom(e+8, b, 0, n)
	d.sealDir(parent, i, e)
	d.modified(parent, i, time)
}

func (d region) remove(parent, i, e, kind, time uint64) {
	d.set32(e, 0)
	d.set16(e+6, 0)
	if kind == directory {
		d.set16(i+26, d.short(i+26)-1)
	}
	d.sealDir(parent, i, e)
	d.modified(parent, i, time)
}

func (d region) release(num, i, h, time uint64) {
	dir := d.short(i)&0xf000 == directory
	if h != 0 {
		d.shrink(num, i, h, 0)
	}
	d.set16(i+26, 0)
	d.setSize(i, 0)
	// Values up to the inode count are reserved for the orphan list.
	// Use the volume creation time until the wall clock is initialized.
	if uint64(uint32(time)) <= d.inodeCount() {
		time = d.word(1024 + 264)
	}
	d.set32(i+20, time)
	d.sealInode(num, i)
	d.changeBit(num, true, dir, false)
}

func (d region) newNode(p *[512]uint64, mode uint64, b region, target uint64) uint64 {
	kind := mode & 0xf000
	num := d.claim(true, kind == directory)
	if num == 0 {
		return noSpace
	}
	i := d.word(block+(num-1)/d.ipg()*64+8)*block + ((num-1)%d.ipg())*256
	generation := d.word(i+100) + 1
	d.clear(i, 256)
	d.set32(i+100, generation)
	d.set16(i, mode)
	d.setOwner(i, p[11], p[12])
	d.set16(i+26, 1)
	d.set16(i+128, 32)
	d.set32(i+8, p[19])
	d.set32(i+144, p[19])
	if kind == socketNode || kind == fifoNode {
		// S_IFSOCK or S_IFIFO has no data fork or extent header.
		d.modified(num, i, p[19])
		return num
	}
	if kind == symlink && target < 60 {
		d.copyFrom(i+40, b, p[6], target)
		d.setSize(i, target)
	} else {
		d.set32(i+32, 0x80000)
		d.extentHeader(i+40, 4)
		if kind != regular {
			pos := d.addBlock(num, i, i+40, 0)
			if pos >= block*d.limit() {
				d.release(num, i, i+40, p[19])
				return pos
			}
			if kind == directory {
				d.set16(i+26, 2)
				d.setSize(i, block)
				d.initDirectory(num, i, p[4], pos)
			} else {
				d.copyFrom(pos, b, p[6], target)
				d.setSize(i, target)
			}
		}
	}
	d.modified(num, i, p[19])
	return num
}

func (d region) create(op uint64, p *[512]uint64, i uint64, b region, capacity uint64) uint64 {
	parent, n := p[4], p[6]
	mode := p[5]
	if op == 12 {
		if p[7] == 0 || p[7] >= block || p[7] > capacity-n {
			return invalid
		}
		for j := uint64(0); j < p[7]; j++ {
			if b.byteAt(n+j) == 0 {
				return invalid
			}
		}
		mode = symlink | 0777
	} else if op == 7 && mode&0xf000 != regular && mode&0xf000 != socketNode && mode&0xf000 != fifoNode && mode&0xf000 != directory {
		return invalid
	}
	old := d.record(parent, i, b, n, false)
	if old >= block*d.limit() {
		return old
	}
	if old != 0 {
		return exists
	}
	num := p[5]
	var child uint64
	if op == 10 {
		child = d.inode(num)
		if child == 0 || num < 12 || d.short(child+26) == 0 || d.short(child+128) != 32 {
			return invalid
		}
		mode = d.short(child)
		if mode&0xf000 != regular && mode&0xf000 != socketNode && mode&0xf000 != fifoNode && mode&0xf000 != symlink {
			return unsupported
		}
		if d.short(child+26) >= 65000 {
			return tooManyLinks
		}
	} else {
		if mode&0xf000 == directory && d.short(i+26) >= 65000 {
			return tooManyLinks
		}
		num = d.newNode(p, mode, b, p[7])
		if num >= block*d.limit() {
			return num
		}
		child = d.inode(num)
	}
	e := d.record(parent, i, b, n, true)
	if e >= block*d.limit() {
		if op != 10 {
			h := uint64(0)
			if d.word(child+32)&0x80000 != 0 {
				h = child + 40
			}
			d.release(num, child, h, p[19])
		}
		return e
	}
	if op == 10 {
		d.set16(child+26, d.short(child+26)+1)
		d.set32(child+12, p[19])
		d.sealInode(num, child)
	}
	d.insert(parent, i, e, num, mode&0xf000, p[19], b, n)
	return num
}
