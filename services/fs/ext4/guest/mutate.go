package guest

func (d region) setOwner(i, uid, gid uint64) {
	d.set16(i+2, uid)
	d.set16(i+120, uid>>16)
	d.set16(i+24, gid)
	d.set16(i+122, gid>>16)
}

func (d region) update(p *[512]uint64, i uint64) uint64 {
	mask := p[5]
	if mask > 63 {
		return invalid
	}
	if mask&1 != 0 {
		d.set16(i, d.short(i)&0xf000|p[9]&0xfff)
	}
	if mask&2 != 0 {
		d.set16(i+2, p[11])
		d.set16(i+120, p[11]>>16)
	}
	if mask&4 != 0 {
		d.set16(i+24, p[12])
		d.set16(i+122, p[12]>>16)
	}
	if mask&8 != 0 {
		d.set32(i+8, p[15])
		d.set32(i+140, 0)
	}
	if mask&16 != 0 {
		d.set32(i+16, p[16])
		d.set32(i+136, 0)
	}
	ctime := p[19]
	if mask&32 != 0 {
		ctime = p[17]
	}
	d.set32(i+12, ctime)
	d.set32(i+132, 0)
	d.sealInode(p[4], i)
	return 0
}

func (d region) mutate(op uint64, p *[512]uint64, i uint64, b region, capacity uint64) uint64 {
	if p[4] < 12 && p[4] != 2 || d.short(i+128) != 32 {
		return unsupported
	}
	if !d.allocatorValid() {
		return ioError
	}
	if op != 8 && op != 13 && p[6] > capacity {
		return invalid
	}
	if op >= 7 && op <= 12 && op != 8 && !b.validName(p[6]) {
		return invalid
	}
	switch op {
	case 14, 17:
		return d.xattr(op, p, i, b, capacity)
	case 9:
		return d.unlink(p, i, b)
	case 11:
		return d.rename(p, i, b, capacity)
	case 7, 10, 12:
		return d.create(op, p, i, b, capacity)
	case 6:
		return d.write(p[4], i, p[5], p[19], b, p[6])
	case 8:
		return d.truncate(p[4], i, p[5], p[19])
	case 13:
		return d.update(p, i)
	}
	return invalid
}
