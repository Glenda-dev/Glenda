//go:build glenda

package platform

import (
	"runtime"
	"syscall"
	"unsafe"
)

func (m *WebMove) State(stage, mode uint64, b []byte) error {
	if len(b) != 16384 || (stage != 4 && stage != 5) || mode < 1 || mode > 2 {
		return syscall.EINVAL
	}
	_, e := invoke(0x25e, uintptr(stage), uintptr(unsafe.Pointer(&b[0])), uintptr(len(b)), uintptr(mode))
	runtime.KeepAlive(b)
	return e
}

// PollBound returns a logical open number in the high word. It conveys no
// access authority and is scoped to this transferred descriptor table.
func (m Message) PollBound(fd int32, mask uint32) (uint64, error) {
	if !m.web || fd < 0 || fd >= 128 {
		return 0, syscall.EBADF
	}
	v, e := invoke(0x246, uintptr(m.Ticket), uintptr(fd), uintptr(mask), 1)
	return uint64(v), e
}
