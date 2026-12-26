package guest

// ext4 metadata uses CRC32C without a final complement. Build the eight
// Castagnoli tables once on the serialized mount path. Do not rely on
// package initialization, hardware CRC instructions or unaligned loads.
var crcTable [8][256]uint32
var accelerated bool

func prepareCRC() {
	accelerated = haveCRC() == 1
	for j := 0; j < 256; j++ {
		c := uint32(j)
		for k := 0; k < 8; k++ {
			for i := 0; i < 8; i++ {
				c = c>>1 ^ (0x82f63b78 & (0 - (c & 1)))
			}
			crcTable[k][j] = c
		}
	}
}
func checksumByte(c uint32, b byte) uint32 {
	return c>>8 ^ crcTable[0][byte(c)^b]
}
func (d region) crc(c uint32, pos, n uint64) uint32 {
	if crcTable[0][1] == 0 {
		prepareCRC()
	}
	// EL1 reports the feature once on the serialized mount path. This
	// volume is pinned to that CPU, including through synchronous calls.
	if accelerated && n >= 8 {
		return extendCRC(c, d.ptr(pos), n)
	}
	return d.softwareCRC(c, pos, n)
}
func (d region) softwareCRC(c uint32, pos, n uint64) uint32 {
	for n > 0 && pos&3 != 0 {
		c = checksumByte(c, d.byteAt(pos))
		pos++
		n--
	}
	for n >= 8 {
		x := uint32(d.word(pos)) ^ c
		y := uint32(d.word(pos + 4))
		c = crcTable[7][byte(x)] ^ crcTable[6][byte(x>>8)] ^ crcTable[5][byte(x>>16)] ^ crcTable[4][byte(x>>24)] ^
			crcTable[3][byte(y)] ^ crcTable[2][byte(y>>8)] ^ crcTable[1][byte(y>>16)] ^ crcTable[0][byte(y>>24)]
		pos += 8
		n -= 8
	}
	for j := uint64(0); j < n; j++ {
		c = checksumByte(c, d.byteAt(pos+j))
	}
	return c
}
func (d region) seed(num uint64) uint32 {
	c := d.crc(^uint32(0), 1024+104, 16)
	for j := 0; j < 4; j++ {
		c = checksumByte(c, byte(num))
		num >>= 8
	}
	return c
}

// Profile geometry bounds the descriptor to block one and each inode
// table to 2048 blocks. flex_bg allows both tables in the first group.
func (d region) inode(num uint64) uint64 {
	return d.inodeRecord(num, num <= d.inodeCount() && d.refs()[num] != 0)
}
func (d region) inodeRecord(num uint64, allowUnlinked bool) uint64 {
	if num == 0 || num > d.inodeCount() {
		return 0
	}
	group := (num - 1) / d.ipg()
	g := block + group*64
	table := d.word(g + 8)
	if table < 2 || table > d.limit()-d.ipg()/16 || d.word(g+40) != 0 {
		return 0
	}
	c := d.descriptorChecksum(group)
	if uint64(c&65535) != d.short(g+30) {
		return 0
	}
	i := table*block + ((num-1)%d.ipg())*256
	if !allowUnlinked && d.short(i+26) == 0 || d.short(i+128) < 4 || uint64(d.inodeChecksum(num, i)) != d.short(i+124)|d.short(i+130)<<16 {
		return 0
	}
	return i
}
func (d region) descriptorChecksum(group uint64) uint32 {
	g := block + group*64
	c := d.crc(d.seed(group), g, 30)
	c = d.crc(checksumByte(checksumByte(c, 0), 0), g+32, 32)
	return c
}
func (d region) inodeChecksum(num, i uint64) uint32 {
	c := d.inodeSeed(num, i)
	c = d.crc(c, i, 124)
	c = d.crc(checksumByte(checksumByte(c, 0), 0), i+126, 4)
	c = d.crc(checksumByte(checksumByte(c, 0), 0), i+132, 124)
	return c
}
func (d region) size(i uint64) uint64 { return d.word(i+4) | d.word(i+108)<<32 }
func (d region) stat(p *[512]uint64, num, i uint64) {
	p[8] = num
	p[9] = d.short(i)
	p[10] = d.size(i)
	p[11] = d.short(i+2) | d.short(i+120)<<16
	p[12] = d.short(i+24) | d.short(i+122)<<16
	p[13] = d.short(i + 26)
	p[14] = d.word(i+28) | d.short(i+116)<<32
	if d.word(i+32)&0x40000 != 0 {
		p[14] *= 8
	}
	p[15] = d.word(i + 8)
	p[16] = d.word(i + 16)
	p[17] = d.word(i + 12)
	p[18] = 0
	if p[9]&0xf000 == 0x2000 || p[9]&0xf000 == 0x6000 {
		p[18] = d.word(i + 40)
		if p[18] == 0 {
			p[18] = d.word(i + 44)
		}
	}
}

func (d region) inodeSeed(num, i uint64) uint32 {
	return d.crc(d.seed(num), i+100, 4)
}
