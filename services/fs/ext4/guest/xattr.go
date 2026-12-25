package guest

const noData = ^uint64(60)

func align4(n uint64) uint64 { return (n + 3) &^ 3 }

// The inode body starts after the 32-byte extra header. Names grow upward,
// aligned values grow downward. In-body offsets are relative to the first
// entry, not to the magic word. External values are never interpreted here.
func (d region) xattr(op uint64, p *[512]uint64, i uint64, b region, capacity uint64) uint64 {
	n, m := p[6], p[7]
	if d.short(i+128) != 32 || d.word(i+104) != 0 || d.short(i+118) != 0 {
		return unsupported
	}
	if op != 16 {
		if n > capacity || n <= 5 || n > 255 {
			return invalid
		}
		if b.byteAt(0) != 'u' || b.byteAt(1) != 's' || b.byteAt(2) != 'e' || b.byteAt(3) != 'r' || b.byteAt(4) != '.' {
			return unsupported
		}
		for k := uint64(5); k < n; k++ {
			if b.byteAt(k) == 0 {
				return invalid
			}
		}
	}
	if op == 14 && (p[5] > 2 || m > capacity-n) {
		return invalid
	}
	if (op == 15 || op == 16) && m > capacity {
		return invalid
	}
	first := i + 164
	end := first
	low := i + 256
	found, total, packed := uint64(0), uint64(0), uint64(0)
	if d.word(i+160) != 0 && d.word(i+160) != 0xea020000 {
		return unsupported
	}
	for d.word(i+160) != 0 && d.word(end) != 0 {
		if end+16 > low || d.byteAt(end+1) != 1 || d.word(end+4) != 0 {
			return unsupported
		}
		name := uint64(d.byteAt(end))
		size := d.word(end + 8)
		off := first + d.short(end+2)
		if size > 92 || off&3 != 0 || off+align4(size) > i+256 {
			return ioError
		}
		if size != 0 && off < low {
			low = off
		}
		packed += align4(size)
		if name == 0 || end+20+align4(name) > low {
			return ioError
		}
		if op == 16 {
			if m != 0 {
				if total+6+name > m {
					return tooSmall
				}
				b.put(total, 'u')
				b.put(total+1, 's')
				b.put(total+2, 'e')
				b.put(total+3, 'r')
				b.put(total+4, '.')
				b.copyFrom(total+5, d, end+16, name)
				b.put(total+5+name, 0)
			}
			total += 6 + name
		} else if n == name+5 {
			k := uint64(0)
			for k < name && b.byteAt(5+k) == d.byteAt(end+16+k) {
				k++
			}
			if k == name {
				found = end
			}
		}
		end += 16 + align4(name)
	}
	if op == 16 {
		return total
	}
	if found == 0 && (op != 14 || p[5] == 2) {
		return noData
	}
	if op == 15 {
		size := d.word(found + 8)
		if m != 0 {
			if size > m {
				return tooSmall
			}
			b.copyFrom(0, d, first+d.short(found+2), size)
		}
		return size
	}
	if op == 14 && found != 0 && p[5] == 1 {
		return exists
	}
	if low+packed != i+256 {
		return unsupported
	}
	var old uint64
	if found != 0 {
		old = align4(d.word(found + 8))
	}
	need := uint64(0)
	if found == 0 {
		need = 16 + align4(n-5)
	}
	if op == 14 && (m > 92 || end+4+need+align4(m) > low+old) {
		return noSpace
	}
	if found != 0 {
		pos := first + d.short(found+2)
		if old != 0 {
			for at := first; at < end; at += 16 + align4(uint64(d.byteAt(at))) {
				if d.word(at+8) != 0 && first+d.short(at+2) < pos {
					d.set16(at+2, d.short(at+2)+old)
				}
			}
			for j := pos; j > low; j-- {
				d.put(j-1+old, d.byteAt(j-1))
			}
			d.clear(low, old)
			low += old
		}
	} else {
		d.set32(i+160, 0xea020000)
		found = end
		d.clear(found, need+4)
		d.put(found, byte(n-5))
		d.put(found+1, 1)
		d.copyFrom(found+16, b, 5, n-5)
	}
	if op == 17 {
		width := 16 + align4(n-5)
		d.copyFrom(found, d, found+width, end-found-width)
		d.clear(end-width, width+4)
		if first == end-width {
			d.set32(i+160, 0)
		}
	} else {
		low -= align4(m)
		d.set16(found+2, low-first)
		d.set32(found+8, m)
		d.set32(found+12, 0)
		d.clear(low, align4(m))
		d.copyFrom(low, b, n, m)
	}
	d.set32(i+12, p[19])
	d.sealInode(p[4], i)
	return 0
}
