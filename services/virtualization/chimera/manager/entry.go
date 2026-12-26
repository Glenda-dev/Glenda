//go:build glendaguest

package manager

import "unsafe"

var active Manager

//export glenda_entry
func Entry(n, address uint64) uint64 {
	if n != 32 || address == 0 || address&7 != 0 || address > ^uint64(0)-255 {
		return Invalid
	}
	p := (*[32]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&address)))
	return active.Dispatch(p)
}
