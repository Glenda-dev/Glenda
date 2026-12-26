//go:build glenda

// Package platform exposes only the signed node service's native boot grants.
// All borrows are synchronous. No user pointer crosses a Portal connection.
package platform

import (
	"errors"
	"runtime"
	"syscall"
	"unsafe"
)

//go:nosplit
func invoke(op, a, b, c, d uintptr) (uintptr, error) {
	v, e := runtime.GlendaCall(op, a, b, c, d)
	if e != 0 {
		return 0, syscall.Errno(e)
	}
	return v, nil
}

func Boot() (uint64, []byte, error) {
	id, err := invoke(4, 0, 0, 0, 0)
	if err != nil {
		return 0, nil, err
	}
	n, err := invoke(5, 0, 0, 0, 0)
	if err != nil {
		return 0, nil, err
	}
	if id == 0 || id > 3 || n < 2 || n > 1<<20 {
		return 0, nil, errors.New("invalid node provisioning")
	}
	buf := make([]byte, n)
	m, err := invoke(5, uintptr(unsafe.Pointer(&buf[0])), n, 0, 0)
	runtime.KeepAlive(buf)
	if err != nil {
		return 0, nil, err
	}
	if m != n {
		return 0, nil, errors.New("short node provisioning")
	}
	return uint64(id), buf, nil
}

// RNIC returns the process-local, boot-pinned transport window. No disk or
// application memory can be reached by addressing beyond this grant.
func RNIC() ([]byte, error) {
	va, err := invoke(6, 0, 0, 0, 0)
	if err != nil {
		return nil, err
	}
	if va == 0 || va&4095 != 0 {
		return nil, syscall.EIO
	}
	return unsafe.Slice((*byte)(unsafe.Pointer(va)), 2<<20), nil
}
