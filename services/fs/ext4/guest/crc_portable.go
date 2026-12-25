//go:build !glenda_crc32c

package guest

import "unsafe"

func haveCRC() uint64 { return 0 }
func extendCRC(state uint32, src unsafe.Pointer, count uint64) uint32 {
	return (region{base: src}).softwareCRC(state, 0, count)
}
