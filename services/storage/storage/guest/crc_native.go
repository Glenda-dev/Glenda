//go:build glenda_crc32c

package guest

import "unsafe"

//go:linkname haveCRC glenda_crc32c_available
func haveCRC() uint64

//go:linkname extendCRC glenda_crc32c
func extendCRC(state uint32, src unsafe.Pointer, count uint64) uint32

func (d volume) checksum() uint32 {
	// Probe on the resident CPU before lending the pinned superblock
	// through the byte preceding s_checksum. ext4 uses the raw CRC state.
	if haveCRC() != 0 {
		return extendCRC(^uint32(0), unsafe.Add(d.base, super), 1020)
	}
	return d.softwareChecksum()
}
