//go:build glendaguest

package guest

import "unsafe"

// Entry borrows the carrier's 16-word control block for one serialized call.
// The argument originates in the supervisor, never from a guest register.
//
//export glenda_entry
func Entry(words, address uint64) uint64 {
	if words != 16 || address == 0 || address&7 != 0 || address > ^uint64(0)-127 {
		return 1
	}
	p := (*[16]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&address)))
	Dispatch(p[:])
	return 0
}
