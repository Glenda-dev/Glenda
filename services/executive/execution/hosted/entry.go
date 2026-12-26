//go:build glendaworkers

package hosted

import "unsafe"

var active Plan

// Entry runs on the signed execution carrier's fixed stack. The adapter
// validates the sole private work page, not an application-supplied VA.
//
//export glenda_workers
func Entry(address uint64) uint64 {
	return uint64(active.Dispatch((*[32]uint64)(unsafe.Pointer(uintptr(address)))))
}
