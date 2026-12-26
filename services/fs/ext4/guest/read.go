package guest

// Map a logical block to a disk byte offset. Zero denotes sparse or
// unwritten space. Each node fits either i_block or one checked block.
func (d region) extent(num, i, logical uint64) uint64 {
	pos, _ := d.extentRun(num, i, logical)
	return pos
}

// extentRun returns the offset and number of blocks with the same mapping
// (consecutive data or holes). Stop at the next key on every level, even
// when a corrupt leaf length overlaps a sibling or a later subtree.
func (d region) extentRun(num, i, logical uint64) (uint64, uint64) {
	return d.walkExtent(num, i, logical, nil)
}

// One synchronous read owns a stable disk and a disjoint destination.
// Reuse a verified leaf only within that read of this inode. Mutating
// callers pass nil because even the same block can change between runs.
func (d region) walkExtent(num, i, logical uint64, verified *uint64) (uint64, uint64) {
	end := uint64(1) << 32
	h := i + 40
	depth := d.short(h + 6)
	limit := uint64(4)
	if depth > 5 || logical > 0xffffffff || d.word(i+32)&0x80000 == 0 {
		return ioError, 0
	}
	for {
		n := d.short(h + 2)
		if d.short(h) != 0xf30a || d.short(h+6) != depth || n > d.short(h+4) || d.short(h+4) != limit {
			return ioError, 0
		}
		e := uint64(0)
		for j := uint64(1); j <= n; j++ {
			next := h + 12*j
			if key := d.word(next); key > logical {
				if key < end {
					end = key
				}
				break
			}
			e = next
		}
		if e == 0 {
			return 0, end - logical
		}
		if depth == 0 {
			length := d.short(e + 4)
			delta := logical - d.word(e)
			if length == 0 {
				return ioError, 0
			}
			if length > 32768 || delta >= length {
				return 0, end - logical
			}
			base := d.word(e + 8)
			if d.short(e+6) != 0 || base == 0 || base+length > d.limit() {
				return ioError, 0
			}
			if length-delta < end-logical {
				end = logical + length - delta
			}
			return (base + delta) * block, end - logical
		}
		child := d.word(e + 4)
		if d.short(e+8) != 0 || child == 0 || child >= d.limit() {
			return ioError, 0
		}
		h = child * block
		if depth != 1 || verified == nil || *verified != h {
			if uint64(d.crc(d.inodeSeed(num, i), h, block-4)) != d.word(h+block-4) {
				return ioError, 0
			}
			if depth == 1 && verified != nil {
				*verified = h
			}
		}
		limit = 340
		depth--
	}
}

func (d region) read(num, i, off uint64, b region, n uint64) uint64 {
	kind := d.short(i) & 0xf000
	if kind == directory {
		return isDir
	}
	if kind != regular && kind != symlink {
		return invalid
	}
	size := d.size(i)
	if off >= size {
		return 0
	}
	if n > size-off {
		n = size - off
	}
	if kind == symlink && size <= 60 && d.word(i+32)&0x80000 == 0 {
		for k := uint64(0); k < n; k++ {
			b.put(k, d.byteAt(i+40+off+k))
		}
		return n
	}
	var verified uint64
	for done := uint64(0); done < n; {
		pos, run := d.walkExtent(num, i, off/block, &verified)
		if pos == ioError {
			return ioError
		}
		start := off % block
		take := run*block - start
		if take > n-done {
			take = n - done
		}
		if pos == 0 {
			b.clear(done, take)
		} else {
			b.copyFrom(done, d, pos+start, take)
		}
		off += take
		done += take
	}
	return n
}

// Rewalk from the block boundary so a forged enumeration cookie cannot
// select bytes inside a name as a directory record.
func (d region) scan(op uint64, p *[512]uint64, i uint64, b region, capacity uint64) uint64 {
	if d.short(i)&0xf000 != directory {
		return notDir
	}
	cookie := p[5]
	if op == 2 {
		cookie = 0
		if p[6] == 0 || p[6] > 255 || p[6] > capacity {
			return invalid
		}
		for k := uint64(0); k < p[6]; k++ {
			if b.byteAt(k) == 0 || b.byteAt(k) == '/' {
				return invalid
			}
		}
	}
	size := d.size(i)
	if size%block != 0 || size > d.limit()*block {
		return ioError
	}
	if cookie > size || cookie&3 != 0 {
		return invalid
	}
	for base := cookie / block * block; base < size; base += block {
		pos := d.extent(p[4], i, base/block)
		if pos == ioError || pos == 0 || !d.validDirectoryBlock(p[4], i, pos, base) {
			return ioError
		}
		for j := uint64(0); j < block; {
			if j+8 > block {
				return ioError
			}
			e := pos + j
			num := d.word(e)
			length := d.short(e + 4)
			n := uint64(d.byteAt(e + 6))
			if length < 8+n || length&3 != 0 || j+length > block {
				return ioError
			}
			current := base + j
			j += length
			if current < cookie || num == 0 {
				continue
			}
			if n == 0 {
				return ioError
			}
			if op == 2 {
				if n != p[6] {
					continue
				}
				k := uint64(0)
				for k < n && d.byteAt(e+8+k) == b.byteAt(k) {
					k++
				}
				if k != n {
					continue
				}
			} else {
				if capacity < n {
					return tooSmall
				}
				for k := uint64(0); k < n; k++ {
					b.put(k, d.byteAt(e+8+k))
				}
			}
			child := d.inode(num)
			if child == 0 {
				return ioError
			}
			d.stat(p, num, child)
			p[7] = base + j
			if op == 2 {
				return num
			}
			return n
		}
	}
	if op == 2 {
		return noEntry
	}
	p[7] = size
	return 0
}

// Linear scans visit both index and leaf blocks. A dx root contains
// "." and "..", while interior nodes appear as unused directory entries.
func (d region) validDirectoryBlock(num, i, pos, base uint64) bool {
	c := d.inodeSeed(num, i)
	if d.word(i+32)&0x1000 != 0 && (base == 0 || d.short(pos+4) == block) {
		off := uint64(8)
		if base == 0 {
			if d.short(pos+4) != 12 || d.short(pos+16) != block-12 || d.byteAt(pos+29) != 8 {
				return false
			}
			off = 32
		}
		limit := d.short(pos + off)
		count := d.short(pos + off + 2)
		if count == 0 || count > limit || off+8*limit != block-8 {
			return false
		}
		c = d.crc(c, pos, off+8*count)
		c = d.crc(c, pos+block-8, 4)
		for k := 0; k < 4; k++ {
			c = checksumByte(c, 0)
		}
	} else {
		if d.word(pos+block-12) != 0 || d.word(pos+block-8) != 0xde00000c {
			return false
		}
		if (!accelerated || cacheHardwareLeaf) && uintptr(d.ptr(pos))&7 == 0 && d.word(i+32)&0x1000 == 0 {
			return d.validLeaf(c, pos)
		}
		c = d.crc(c, pos, block-12)
	}
	return uint64(c) == d.word(pos+block-4)
}

// Serialized service, one mounted disk. Retain only copies and integer
// identities. Every hit compares the entire block, including its tail.
var leaves [8]struct {
	disk uintptr
	pos  uint64
	seed uint32
	data [block / 8]uint64
}
var nextLeaf int

func (d region) validLeaf(seed uint32, pos uint64) bool {
	if d.paged() {
		return uint64(d.crc(seed, pos, block-12)) == d.word(pos+block-4)
	}
	src := (*[block / 8]uint64)(d.ptr(pos))
	slot := nextLeaf
	for j := 0; j < len(leaves); j++ {
		s := &leaves[j]
		if s.disk != uintptr(d.base) || s.pos != pos {
			continue
		}
		slot = j
		if s.seed == seed {
			k := 0
			for k < len(src) && src[k] == s.data[k] {
				k++
			}
			if k == len(src) {
				return true
			}
		}
		break
	}
	if uint64(d.crc(seed, pos, block-12)) != d.word(pos+block-4) {
		return false
	}
	s := &leaves[slot]
	s.disk, s.pos, s.seed = uintptr(d.base), pos, seed
	copy(s.data[:], src[:])
	nextLeaf = (slot + 1) % len(leaves)
	return true
}
