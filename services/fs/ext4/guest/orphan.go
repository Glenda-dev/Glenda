package guest

// Each resident instance owns one volume. Descriptions and working
// directories hold references independently of the namespace link count.
// The superblock's s_last_orphan and each unlinked inode's i_dtime form the
// legacy ext4 orphan chain. These fields participate in normal checksums and
// the same checkpoint as the directory operation.
const orphanHead = 1024 + 232

var holds [maxInodes + 1]uint16
var orphanSeen [maxInodes / 8]byte

func (d region) orphan(num, i, time uint64) {
	d.set16(i+26, 0)
	d.set32(i+12, time)
	d.set32(i+20, d.word(orphanHead))
	d.sealInode(num, i)
	d.set32(orphanHead, num)
	d.sealSuper()
}

func (d region) orphanLeaf(num, i uint64) uint64 {
	if num < 12 || i == 0 || d.short(i+26) != 0 || d.short(i+128) != 32 || d.word(i+104) != 0 || d.short(i+118) != 0 {
		return dirty
	}
	bit := (num - 1) % d.ipg()
	group := block + (num-1)/d.ipg()*64
	if d.short(group+18)&1 != 0 || d.byteAt(d.word(group+4)*block+bit/8)&(1<<(bit&7)) == 0 {
		return dirty
	}
	kind := d.short(i) & 0xf000
	if kind == socketNode || kind == fifoNode {
		if d.word(i+32)&0x80000 != 0 || d.word(i+28) != 0 || d.short(i+116) != 0 {
			return dirty
		}
		return 0
	}
	if kind == symlink && d.word(i+32)&0x80000 == 0 {
		return 0
	}
	if kind != directory && kind != regular && kind != symlink {
		return dirty
	}
	return d.writableLeaf(num, i)
}

// A new mount follows checkpoint replay and precedes every open. Validate
// the entire chain before freeing its first inode. A valid chain contains
// only allocated zero-link inodes, with no repeated number.
func (d region) recoverOrphans(time uint64) uint64 {
	if d.marks == nil || !d.allocatorValid() {
		return dirty
	}
	seen := &orphanSeen
	clear(seen[:])
	for num := d.word(orphanHead); num != 0; {
		if num < 12 || num > d.inodeCount() {
			return dirty
		}
		slot, mask := (num-1)/8, byte(1<<((num-1)&7))
		if seen[slot]&mask != 0 {
			return dirty
		}
		seen[slot] |= mask
		i := d.inodeRecord(num, true)
		if d.orphanLeaf(num, i) >= block*d.limit() {
			return dirty
		}
		num = d.word(i + 20)
	}
	for num := d.word(orphanHead); num != 0; {
		i := d.inodeRecord(num, true)
		h := d.orphanLeaf(num, i)
		next := d.word(i + 20)
		d.set32(orphanHead, next)
		d.release(num, i, h, time)
		num = next
	}
	return 0
}

func (d region) putInode(num, i, time uint64) uint64 {
	if d.refs()[num] == 0 {
		return invalid
	}
	if d.refs()[num] > 1 || d.short(i+26) != 0 {
		d.refs()[num]--
		return 0
	}
	if d.marks == nil || !d.allocatorValid() {
		return dirty
	}
	h := d.orphanLeaf(num, i)
	if h >= block*d.limit() {
		return h
	}
	// Close may retire a node from the middle of the chain.
	var prev, record uint64
	cursor := d.word(orphanHead)
	for steps := 0; cursor != num; steps++ {
		if uint64(steps) >= d.inodeCount() || cursor == 0 {
			return dirty
		}
		prev = cursor
		record = d.inode(cursor)
		if record == 0 || d.short(record+26) != 0 {
			return dirty
		}
		cursor = d.word(record + 20)
	}
	if prev == 0 {
		d.set32(orphanHead, d.word(i+20))
	} else {
		d.set32(record+20, d.word(i+20))
		d.sealInode(prev, record)
	}
	d.release(num, i, h, time)
	d.refs()[num] = 0
	return 0
}
