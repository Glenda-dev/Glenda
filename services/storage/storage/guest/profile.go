package guest

import "glenda/services/storage/storage/profile"

// The leaf has no Go package initialization. Build the Castagnoli tables
// lazily under the same exclusive ownership as the volume. The 1020 bytes
// of the superblock are word aligned on both little-endian targets.
var crcTable [4][256]uint32

func prepareChecksum() {
	if crcTable[0][1] == 0 {
		for i := 0; i < 256; i++ {
			v := uint32(i)
			for k := 0; k < 4; k++ {
				for bit := 0; bit < 8; bit++ {
					v = v>>1 ^ (0x82f63b78 & (0 - (v & 1)))
				}
				crcTable[k][i] = v
			}
		}
	}
}
func (d volume) softwareChecksum() uint32 {
	prepareChecksum()
	c := ^uint32(0)
	for j := uint64(super); j < super+1020; j += 4 {
		x := d.le(j) ^ c
		c = crcTable[3][byte(x)] ^ crcTable[2][byte(x>>8)] ^
			crcTable[1][byte(x>>16)] ^ crcTable[0][byte(x>>24)]
	}
	return c
}

// ext4 metadata_csum uses CRC32C seeded with the UUID, followed by
// either the group number or the inode number and generation. Checksum
// fields are zero while computing the checksum. Never mutate a loan.
func (d volume) metadataCRC(c uint32, pos, n uint64) uint32 {
	for ; n > 0; n-- {
		c = c>>8 ^ crcTable[0][byte(c)^d.byteAt(pos)]
		pos++
	}
	return c
}
func crcWord(c, v uint32) uint32 {
	for k := 0; k < 4; k++ {
		c = c>>8 ^ crcTable[0][byte(c)^byte(v)]
		v >>= 8
	}
	return c
}
func crcZero16(c uint32) uint32 {
	c = c>>8 ^ crcTable[0][byte(c)]
	return c>>8 ^ crcTable[0][byte(c)]
}
func (d volume) descriptorCRC(group uint64) uint32 {
	g := block + group*64
	seed := crcWord(d.metadataCRC(^uint32(0), super+104, 16), uint32(group))
	return d.metadataCRC(crcZero16(d.metadataCRC(seed, g, 30)), g+32, 32) & 65535
}
func (d volume) journalCRC(inode uint64) uint32 {
	seed := crcWord(d.metadataCRC(^uint32(0), super+104, 16), 8)
	seed = crcWord(seed, d.le(inode+100))
	c := crcZero16(d.metadataCRC(seed, inode, 124))
	c = crcZero16(d.metadataCRC(c, inode+126, 4))
	return d.metadataCRC(c, inode+132, 124)
}

// A single initialized extent must fit entirely in allocated data
// blocks. The log's allocation is invariant across partial checkpoints.
// Other bits may still be from a previous transaction during recovery.
func (d volume) allocated(reserve uint64) bool {
	end := d.journal + logBlocks
	for n := d.journal; n < end; {
		group := n / ext4profile.Group
		g := block + 64*group
		bitmap := ext4profile.Meta(group, reserve) + group%2
		if uint64(d.le(g)) != bitmap || d.le(g+32) != 0 || d.le(g+16)&(2<<16) != 0 ||
			d.descriptorCRC(group) != d.le(g+28)>>16 {
			return false
		}
		for n < end && n/ext4profile.Group == group {
			bit := n % ext4profile.Group
			v := d.byteAt(bitmap*block + bit/8)
			if bit&7 == 0 && end-n >= 8 {
				if v != 255 {
					return false
				}
				n += 8
			} else {
				if v&(1<<(bit&7)) == 0 {
					return false
				}
				n++
			}
		}
	}
	return true
}

// Validate both independent copies of the journal extent before issuing
// I/O. Recheck the original binding after loading the old superblock or
// applying replay, even when the replacement metadata has valid CRCs.
func (d volume) validate() uint64 {
	ipg := ext4profile.IPG(d.blocks)
	groups := (d.blocks + ext4profile.Group - 1) / ext4profile.Group
	if d.le(super+56) != 0x1ef53 || uint64(d.le(super+4)) != d.blocks || d.le(super+336) != 0 ||
		d.le(super+20) != 0 || d.le(super+24) != 2 || d.le(super+92) != 0x3c || d.le(super+96)&^recoverFlag != 0x2c2 ||
		d.le(super+100) != 0x46b || d.le(super+224) != 8 || d.le(super+228) != 0 ||
		uint64(d.le(super)) != groups*ipg || d.le(super+32) != ext4profile.Group || uint64(d.le(super+40)) != ipg ||
		d.le(super+88)&65535 != 256 || d.le(super+252)>>16 != 64 || d.byteAt(super+253) != 1 ||
		(d.byteAt(super+372) != 1 && !(d.blocks == blocks && d.byteAt(super+372) == 4)) {
		return unsupported
	}
	if d.le(super+1020) != d.checksum() {
		return corrupt
	}
	reserve := uint64(d.le(super+204) >> 16)
	if reserve > 1024 || d.table != ext4profile.Meta(0, reserve)+4 ||
		uint64(d.le(block+8)) != d.table || d.le(block+40) != 0 ||
		d.journal != uint64(d.le(super+288)) || d.le(super+328) != 0 || d.le(super+332) != logBlocks*block ||
		!ext4profile.Data(d.blocks, reserve, d.journal, logBlocks) {
		return unsupported
	}
	prepareChecksum()
	if d.descriptorCRC(0) != d.le(block+28)>>16 {
		return corrupt
	}
	// A mounted checkpoint may contain an open, unlinked inode. Storage
	// preserves its head across journal replay but never follows the chain.
	// ext4 validates the complete chain before reclaiming any inode on mount.
	if head := d.le(super + 232); head != 0 {
		if head < 12 || head > d.le(super) {
			return corrupt
		}
	}
	inode := d.table*block + 7*256
	if d.le(inode)&0xf000 != 0x8000 || d.le(inode+108) != 0 || d.le(inode+128)&65535 < 4 || d.le(inode+4) != logBlocks*block || d.le(inode+32) != 0x80000 ||
		d.le(inode+40) != 0x1f30a || d.le(inode+44) != 4 || d.le(inode+52) != 0 ||
		d.le(inode+56) != logBlocks || uint64(d.le(inode+60)) != d.journal {
		return unsupported
	}
	for i := uint64(0); i < 60; i += 4 {
		if d.le(inode+40+i) != d.le(super+268+i) {
			return unsupported
		}
	}
	stored := d.le(inode+124)&65535 | d.le(inode+128)&0xffff0000
	if d.journalCRC(inode) != stored || !d.allocated(reserve) {
		return corrupt
	}
	if d.be(d.js) != magic || d.be(d.js+4) != 4 || d.be(d.js+12) != block || d.be(d.js+16) != logBlocks ||
		d.be(d.js+20) != 1 || d.be(d.js+32) != 0 || d.be(d.js+36) != 0 || d.be(d.js+40) != 0 ||
		d.be(d.js+44) != 0 || d.be(d.js+64) != 1 {
		return unsupported
	}
	for j := uint64(0); j < 16; j++ {
		if d.byteAt(d.js+48+j) != d.byteAt(super+104+j) {
			return corrupt
		}
	}
	return 0
}

func (d volume) needsRecovery(on bool) {
	v := d.le(super+96) &^ recoverFlag
	if on {
		v |= recoverFlag
	}
	d.putLE(super+96, v)
	d.putLE(super+1020, d.checksum())
}
