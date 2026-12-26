//go:build glenda

package platform

import (
	"runtime"
	"syscall"
	"unsafe"
)

// GrowthPlan is derived from an outstanding Memory.Map or Memory.Unmap request. The caller
// cannot specify an arbitrary window on behalf of the application.
func (m *WebMove) GrowthPlan(ticket uint64) ([4]uint64, error) {
	var r [4]uint64
	if ticket == 0 {
		return r, syscall.EINVAL
	}
	_, e := invoke(0x25a, uintptr(ticket), uintptr(unsafe.Pointer(&r)), unsafe.Sizeof(r), 0)
	runtime.KeepAlive(&r)
	return r, e
}
func (m *WebMove) PrepareGrowth(seq uint64, r [4]uint64, remove bool) error {
	var drop uintptr
	if remove {
		drop = 1
	}
	_, e := invoke(0x25b, uintptr(seq), uintptr(unsafe.Pointer(&r)), unsafe.Sizeof(r), drop)
	runtime.KeepAlive(&r)
	return e
}

func (m *WebMove) PublishGrowth(seq uint64) error {
	_, e := invoke(0x25c, uintptr(seq), 0, 0, 0)
	return e
}
func (m *WebMove) SealGrowth(seq uint64) error {
	_, e := invoke(0x25d, uintptr(seq), 0, 0, 0)
	return e
}
