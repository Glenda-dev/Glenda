package guest

const maxSize = 0xffffffff * block

func (d region) setSize(i, n uint64) {
	d.set32(i+4, n)
	d.set32(i+108, n>>32)
}

func (d region) modified(num, i, time uint64) {
	d.set32(i+12, time)
	d.set32(i+16, time)
	d.set32(i+132, 0)
	d.set32(i+136, 0)
	d.sealInode(num, i)
}

func (d region) extentHeader(h, limit uint64) {
	d.set16(h, 0xf30a)
	d.set16(h+4, limit)
}

func (d region) sealLeaf(num, i, h uint64) {
	if h == i+40 {
		return
	}
	d.set32(i+52, d.word(h+12))
	d.set32(h+block-4, uint64(d.crc(d.inodeSeed(num, i), h, block-4)))
	d.mark(h)
}

// Mutations support the inode root and a single external leaf. Validate the
// entire tree before any frees. Refuse deeper trees and unwritten extents.
func (d region) writableLeaf(num, i uint64) uint64 {
	h := i + 40
	if d.word(i+32)&0x80000 == 0 || d.short(h) != 0xf30a || d.short(h+4) != 4 {
		return unsupported
	}
	if d.short(h+6) != 0 {
		if d.short(h+6) != 1 || d.short(h+2) != 1 {
			return unsupported
		}
		if d.extent(num, i, d.word(h+12)) == ioError {
			return ioError
		}
		h = d.word(h+16) * block
	}
	n := d.short(h + 2)
	if n > d.short(h+4) {
		return ioError
	}
	end := uint64(0)
	for k := uint64(1); k <= n; k++ {
		e := h + 12*k
		base := d.word(e + 8)
		size := d.short(e + 4)
		if size > 32768 {
			return unsupported
		}
		if size == 0 || d.short(e+6) != 0 || !d.dataRange(base, size) || base+size > d.limit() || d.word(e) < end {
			return ioError
		}
		// Data must never overwrite the metadata that describes this run.
		if (base <= h/block && h/block < base+size) || (base <= i/block && i/block < base+size) {
			return ioError
		}
		end = d.word(e) + size
	}
	return h
}

// Allocate only after establishing the insertion point. A failed expansion
// releases the speculative data block and leaves the original mapping intact.
func (d region) addBlock(num, i, h, logical uint64) uint64 {
	pos, _ := d.addRun(num, i, h, logical, 1)
	return pos
}

func (d region) addRun(num, i, h, logical, limit uint64) (uint64, uint64) {
	n := d.short(h + 2)
	next := uint64(1)
	for next <= n && d.word(h+12*next) < logical {
		next++
	}
	prev := h + 12*(next-1)
	length := d.short(prev + 4)
	// A full root may need a separate leaf immediately after the first
	// data block. Preserve the original allocation order and rollback.
	if n == d.short(h+4) {
		limit = 1
	} else if next > 1 && length < 32768 && limit > 32768-length {
		limit = 32768 - length
	}
	data, count := d.claimRun(false, false, limit)
	if data == 0 {
		return noSpace, 0
	}
	if next > 1 && length < 32768 && d.word(prev)+length == logical && d.word(prev+8)+length == data {
		d.set16(prev+4, length+count)
	} else {
		if n == d.short(h+4) {
			if h != i+40 {
				d.changeBit(data, false, false, false)
				return noSpace, 0
			}
			leaf := d.claim(false, false)
			if leaf == 0 {
				d.changeBit(data, false, false, false)
				return noSpace, 0
			}
			h = leaf * block
			d.copyFrom(h, d, i+40, 60)
			d.set16(h+4, 340)
			d.clear(i+40, 60)
			d.extentHeader(i+40, 4)
			d.set16(i+42, 1)
			d.set16(i+46, 1)
			d.set32(i+56, leaf)
			d.set32(i+28, d.word(i+28)+8)
		}
		for j := n; j >= next; j-- {
			d.copyFrom(h+12*(j+1), d, h+12*j, 12)
		}
		e := h + 12*next
		d.set32(e, logical)
		d.set32(e+4, count)
		d.set32(e+8, data)
		d.set16(h+2, n+1)
	}
	d.set32(i+28, d.word(i+28)+8*count)
	d.sealLeaf(num, i, h)
	return data * block, count
}

func (d region) write(num, i, off, time uint64, b region, n uint64) uint64 {
	if d.short(i)&0xf000 != regular {
		return invalid
	}
	if off > maxSize || n > maxSize-off {
		return tooBig
	}
	if n == 0 {
		return 0
	}
	h := d.writableLeaf(num, i)
	if h >= block*d.limit() {
		return h
	}
	done := uint64(0)
	for done < n {
		pos, run := d.extentRun(num, i, off/block)
		if pos == 0 {
			// Stop at the next mapped key as well as the end of the write.
			needed := (off%block + n - done + block - 1) / block
			if run > needed {
				run = needed
			}
			pos, run = d.addRun(num, i, h, off/block, run)
			if d.short(i+46) != 0 {
				h = d.word(i+56) * block
			}
		}
		if pos >= block*d.limit() {
			if done == 0 {
				return pos
			}
			break
		}
		take := run*block - off%block
		if take > n-done {
			take = n - done
		}
		d.copyFrom(pos+off%block, b, done, take)
		for end := pos + off%block + take; pos < end; pos += block {
			d.mark(pos)
		}
		off += take
		done += take
	}
	if off > d.size(i) {
		d.setSize(i, off)
	}
	d.modified(num, i, time)
	return done
}

func (d region) shrink(num, i, h, size uint64) {
	keep := (size + block - 1) / block
	n := d.short(h + 2)
	for n != 0 {
		e := h + 12*n
		start := d.word(e)
		count := d.short(e + 4)
		base := d.word(e + 8)
		for count != 0 && start+count > keep {
			// Split a physical extent at each block-group boundary.
			drop := (base+count-1)%32768 + 1
			if drop > count {
				drop = count
			}
			if drop > start+count-keep {
				drop = start + count - keep
			}
			count -= drop
			d.changeBits(base+count, drop, false, false, false)
			d.set32(i+28, d.word(i+28)-8*drop)
		}
		if count != 0 {
			d.set16(e+4, count)
			if size%block != 0 && start+count == keep {
				pos := (base + count - 1) * block
				d.clear(pos+size%block, block-size%block)
				d.mark(pos)
			}
			break
		}
		d.clear(e, 12)
		n--
	}
	d.set16(h+2, n)
	if n <= 4 && h != i+40 {
		d.mark(h)
		d.copyFrom(i+40, d, h, 60)
		d.set16(i+44, 4)
		d.changeBit(h/block, false, false, false)
		d.set32(i+28, d.word(i+28)-8)
	} else {
		d.sealLeaf(num, i, h)
	}
}

func (d region) truncate(num, i, size, time uint64) uint64 {
	if d.short(i)&0xf000 != regular {
		return invalid
	}
	if size > maxSize {
		return tooBig
	}
	h := d.writableLeaf(num, i)
	if h >= block*d.limit() {
		return h
	}
	if size < d.size(i) {
		d.shrink(num, i, h, size)
	}
	d.setSize(i, size)
	d.modified(num, i, time)
	return 0
}
