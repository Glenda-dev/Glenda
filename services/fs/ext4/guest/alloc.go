package guest

import "unsafe"

const (
	exists       = ^uint64(16)
	noSpace      = ^uint64(27)
	tooBig       = ^uint64(26)
	notEmpty     = ^uint64(38)
	tooManyLinks = ^uint64(30)
)

func (d region) mark(pos uint64) {
	mask := region{base: d.marks}
	n := pos / block
	old, bit := mask.byteAt(n/8), byte(1<<(n&7))
	if old&bit == 0 {
		mask.put(n/8, old|bit)
		// The storage service always counts block zero separately.
		if n != 0 && d.count != nil {
			*d.count++
		}
	}
}

func (d region) set16(pos, v uint64) { *(*uint16)(d.ptr(pos)) = uint16(v) }
func (d region) set32(pos, v uint64) { *(*uint32)(d.ptr(pos)) = uint32(v) }
func (d region) clear(pos, n uint64) {
	if d.paged() {
		for n > 0 {
			take := block - pos%block
			if take > n {
				take = n
			}
			clear(unsafe.Slice((*byte)(d.ptr(pos)), take))
			pos += take
			n -= take
		}
		return
	}
	clear(unsafe.Slice((*byte)(d.ptr(pos)), n))
}

// copyFrom moves n bytes within the checked disk and transfer regions.
// The ARM64 guest memmove loops a word at a time. Group aligned, disjoint
// runs into 64-byte batches. Both unsigned distances must cover n so either
// address can come first. Keep copy's overlap semantics for all other moves.
func (d region) copyFrom(pos uint64, b region, off, n uint64) {
	if d.paged() || b.paged() {
		for n > 0 {
			take := n
			if d.paged() && take > block-pos%block {
				take = block - pos%block
			}
			if b.paged() && take > block-off%block {
				take = block - off%block
			}
			copy(unsafe.Slice((*byte)(d.ptr(pos)), take), unsafe.Slice((*byte)(b.ptr(off)), take))
			n -= take
			pos += take
			off += take
		}
		return
	}
	dst, src := d.ptr(pos), b.ptr(off)
	if n >= 256 && (uintptr(dst)|uintptr(src))&7 == 0 &&
		uintptr(dst)-uintptr(src) >= uintptr(n) && uintptr(src)-uintptr(dst) >= uintptr(n) {
		i := uint64(0)
		for ; i <= n-64; i += 64 {
			a := (*[8]uint64)(unsafe.Add(dst, i))
			x := (*[8]uint64)(unsafe.Add(src, i))
			*a = *x
		}
		if i == n {
			return
		}
		dst, src, n = unsafe.Add(dst, i), unsafe.Add(src, i), n-i
	}
	copy(unsafe.Slice((*byte)(dst), n), unsafe.Slice((*byte)(src), n))
}

func (d region) sealInode(num, i uint64) {
	c := uint64(d.inodeChecksum(num, i))
	d.set16(i+124, c)
	d.set16(i+130, c>>16)
	d.mark(i)
}

func (d region) sealSuper() {
	d.set32(2044, uint64(d.crc(^uint32(0), 1024, 1020)))
	d.mark(1024)
}

func (d region) bitmapChecksum(pos, count uint64) uint64 {
	return uint64(d.crc(d.crc(^uint32(0), 1024+104, 16), pos, count/8))
}

// Two-group flex_bg on the build volumes keeps each pair of tables and
// bitmaps in the even group. Backups follow ext4's sparse_super policy.
func (d region) meta(group uint64) uint64 {
	if group < 2 {
		return d.limit()/2048 + 1
	}
	return (group &^ 1) * 32768
}
func (d region) reserved(group uint64) uint64 {
	if group&1 == 0 {
		return d.meta(group) - group*32768 + 4 + d.ipg()/8
	}
	switch group {
	case 1, 3, 5, 7, 9, 25, 27, 49:
		return d.limit()/2048 + 1
	}
	return 0
}
func (d region) dataRange(n, size uint64) bool {
	if n+size > d.limit() {
		return false
	}
	for group := n / 32768; group*32768 < n+size; group++ {
		if group*32768+d.reserved(group) > n && d.reserved(group) != 0 {
			return false
		}
	}
	var log uint64
	switch d.limit() {
	case 57344:
		log = 4135
	case blocks:
		log = 32801
	case 1 << 17:
		log = 32833
	case 1 << 18:
		log = 163969
	case 2 << 18:
		log = 295169
	case 4 << 18:
		log = 557056
	case 6 << 18:
		log = 819969
	case 8 << 18:
		log = 1081344
	}
	return n+size <= log || n >= log+4096
}

// The resident service exclusively owns a mounted disk. On build volumes
// verify every bitmap at mount, then checksum changes in changeBit. Native
// callers without an exclusive counter revalidate on each mutation.
var checkedMount uintptr

func (d region) allocatorValid() bool {
	if uint64(d.crc(^uint32(0), 1024, 1020)) != d.word(2044) {
		return false
	}
	if d.limit() != blocks && d.count != nil && checkedMount == uintptr(d.base) {
		return true
	}
	return d.checkGroups()
}
func (d region) checkGroups() bool {
	if d.short(1024+206) != d.limit()/2048-1 || (d.limit() != blocks && d.byteAt(1024+372) != 1) {
		return false
	}
	for group := uint64(0); group < d.groups(); group++ {
		g := block + group*64
		meta := d.meta(group)
		flags := d.short(g + 18)
		if uint64(d.descriptorChecksum(group)&65535) != d.short(g+30) ||
			d.word(g) != meta+group%2 || d.word(g+4) != meta+2+group%2 ||
			d.word(g+8) != meta+4+d.ipg()/16*(group%2) ||
			d.word(g+32) != 0 || d.word(g+36) != 0 || d.word(g+40) != 0 || flags&^7 != 0 {
			return false
		}
		if flags&2 != 0 {
			// Only a wholly free odd group can have an absent block map.
			if d.reserved(group) != 0 || d.short(g+12) != 32768 {
				return false
			}
		} else if d.bitmapChecksum(d.word(g)*block, 32768) != d.short(g+24)|d.short(g+56)<<16 {
			return false
		}
		if flags&1 != 0 {
			if group == 0 || d.short(g+14) != d.ipg() {
				return false
			}
		} else if d.bitmapChecksum(d.word(g+4)*block, d.ipg()) != d.short(g+26)|d.short(g+58)<<16 {
			return false
		}
	}
	return true
}

// One bit per resource. Inodes are one-based and blocks are zero-based.
func (d region) changeBit(number uint64, inode, dir, claim bool) {
	d.changeBits(number, 1, inode, dir, claim)
}

// One inode or a run of blocks entirely within one group. The caller has
// validated the whole run. Seal the bitmap, descriptor and superblock once
// before returning to any code that can read or publish the metadata.
func (d region) changeBits(number, count uint64, inode, dir, claim bool) {
	shift, items, flag := uint64(0), uint64(32768), uint64(2)
	sb := uint64(1024 + 12)
	if inode {
		shift = 2
		number--
		sb += 4
		items = d.ipg()
		flag = 1
	}
	group, bit := number/items, number%items
	g := block + group*64
	mapPos := d.word(g+shift*2) * block
	if d.short(g+18)&flag != 0 {
		d.clear(mapPos, items/8)
		for j := items / 8; j < block; j += 8 {
			*(*uint64)(d.ptr(mapPos + j)) = ^uint64(0)
		}
		d.set16(g+18, d.short(g+18)&^flag)
	}
	for j := bit; j < bit+count; j++ {
		a := mapPos + j/8
		mask := byte(1 << (j % 8))
		if claim {
			d.put(a, d.byteAt(a)|mask)
		} else {
			d.put(a, d.byteAt(a)&^mask)
		}
	}
	delta := count
	if claim {
		delta = -count
		if inode && d.short(g+28) > items-1-bit {
			d.set16(g+28, items-1-bit)
		}
	}
	d.set32(sb, d.word(sb)+delta)
	d.set16(g+12+shift, d.short(g+12+shift)+delta)
	if dir {
		d.set16(g+16, d.short(g+16)-delta)
	}
	sum := d.bitmapChecksum(mapPos, items)
	d.set16(g+24+shift, sum)
	d.set16(g+56+shift, sum>>16)
	d.set16(g+30, uint64(d.descriptorChecksum(group)))
	d.mark(mapPos)
	d.mark(g)
	d.sealSuper()
}

func (d region) claim(inode, dir bool) uint64 {
	n, _ := d.claimRun(inode, dir, 1)
	return n
}

// Preserve first-fit order. Never skip a busy bit to obtain a longer run.
func (d region) claimRun(inode, dir bool, limit uint64) (uint64, uint64) {
	for group := uint64(0); group < d.groups(); group++ {
		g := block + group*64
		items, shift, flag := uint64(32768), uint64(0), uint64(2)
		start := d.reserved(group)
		if inode {
			items, shift, flag = d.ipg(), 2, 1
			start = 0
			if group == 0 {
				start = 11
			}
		}
		if d.short(g+12+shift) == 0 {
			continue
		}
		mapPos := d.word(g+shift*2) * block
		lazy := d.short(g+18)&flag != 0
		for bit := start; bit < items; bit++ {
			if !lazy {
				if bit&63 == 0 && d.word(mapPos+bit/8) == 0xffffffff && d.word(mapPos+bit/8+4) == 0xffffffff {
					bit += 63
					continue
				}
				if d.byteAt(mapPos+bit/8)&(1<<(bit%8)) != 0 {
					continue
				}
			}
			n := group*items + bit
			count := uint64(1)
			if inode {
				n++
			} else {
				if !d.dataRange(n, 1) {
					return 0, 0
				}
				free := d.short(g + 12)
				for count < limit && count < free && bit+count < items {
					j := bit + count
					if !lazy && d.byteAt(mapPos+j/8)&(1<<(j%8)) != 0 || !d.dataRange(n+count, 1) {
						break
					}
					count++
				}
			}
			d.changeBits(n, count, inode, dir, true)
			if !inode {
				d.clear(n*block, count*block)
				for j := uint64(0); j < count; j++ {
					d.mark((n + j) * block)
				}
			}
			return n, count
		}
	}
	return 0, 0
}
