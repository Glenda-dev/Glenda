//go:build glenda_crc32c

package guest

import "unsafe"

//go:linkname haveCRC glenda_crc32c_available
func haveCRC() uint64

//go:linkname extendCRC glenda_crc32c
func extendCRC(state uint32, src unsafe.Pointer, count uint64) uint32
