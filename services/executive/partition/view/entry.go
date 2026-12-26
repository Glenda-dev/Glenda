//go:build glendaguest

package view

import "unsafe"

var active Provider

//export glenda_entry
func Entry(words, address uint64) uint64 {
	if words != 32 || address == 0 || address&7 != 0 || address > ^uint64(0)-255 {
		return Invalid
	}
	packet := (*[32]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&address)))
	return active.Dispatch(packet)
}
