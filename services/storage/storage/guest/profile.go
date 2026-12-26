package guest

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

// The internal journal is the single initialized 4096-block extent of
// reserved inode 8. This profile has no journal checksums, revoke records,
// 64-bit tags, or fast commits. Reject other layouts before issuing I/O.
func (d volume) validate() uint64 {
	if d.le(super+56) != 0x1ef53 || uint64(d.le(super+4)) != d.blocks || d.le(super+336) != 0 ||
		d.le(super+24) != 2 || d.le(super+92) != 0x3c || d.le(super+96)&^recoverFlag != 0x2c2 ||
		d.le(super+100) != 0x46b || d.le(super+224) != 8 ||
		uint64(d.le(block+8)) != d.table || d.le(block+40) != 0 {
		return unsupported
	}
	// Noncompact volumes have two groups per flex and 256-byte inodes.
	if d.paged() && (d.le(super) != blocks || d.le(super+32) != 32768 || d.le(super+40) != 32768 ||
		d.le(super+88)&0xffff != 256 || d.le(super+252)>>16 != 64 || d.le(super+372)&255 != 1 ||
		d.le(super+204)>>16 != 27) {
		return unsupported
	}
	if !d.paged() && d.blocks != blocks && (uint64(d.le(super)) != d.blocks/4 ||
		d.le(super+32) != 32768 || d.le(super+40) != 8192 || d.le(super+88)&0xffff != 256 ||
		d.le(super+252)>>16 != 64 || d.le(super+372)&255 != 1 ||
		uint64(d.le(super+204)>>16) != d.blocks/2048-1) {
		return unsupported
	}
	if d.le(super+1020) != d.checksum() {
		return corrupt
	}
	// A mounted checkpoint may contain an open, unlinked inode. Storage
	// preserves its head across journal replay but never follows the chain.
	// ext4 validates the complete chain before reclaiming any inode on mount.
	if head := d.le(super + 232); head != 0 {
		limit := d.blocks / 4
		if d.blocks == blocks || d.paged() {
			limit = blocks
		}
		if head < 12 || head > d.le(super) || uint64(head) > limit {
			return corrupt
		}
	}
	inode := d.table*block + 7*256
	if d.le(inode+4) != logBlocks*block || d.le(inode+32) != 0x80000 ||
		d.le(inode+40) != 0x1f30a || d.le(inode+44) != 4 || d.le(inode+52) != 0 ||
		d.le(inode+56) != logBlocks || uint64(d.le(inode+60)) != d.journal {
		return unsupported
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
