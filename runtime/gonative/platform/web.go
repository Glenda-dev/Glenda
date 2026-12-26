//go:build glenda

package platform

import (
	"runtime"
	"syscall"
	"unsafe"
)

// LaunchWeb attaches the approved interpreter and Nginx master to PID 1's
// provider. Unix file handles remain local to the presenting process.
func LaunchWeb() (*Application, error) {
	epoch, err := invoke(0x240, 0, 0, 0, 0)
	if err != nil {
		return nil, err
	}
	if epoch == 0 {
		return nil, syscall.EPROTO
	}
	return &Application{Epoch: uint64(epoch), web: true}, nil
}

// The borrow is valid only for this pending call. A delayed operation
// cannot use the address after the provider settles or forwards the call.
func (m Message) ReadAt(va uint64, dst []byte) error {
	if !m.web {
		return syscall.EACCES
	}
	return m.access(0x243, va, dst)
}
func (m Message) WriteAt(va uint64, src []byte) error {
	if !m.web {
		return syscall.EACCES
	}
	return m.access(0x244, va, src)
}

func (m Message) ForwardLocal() error {
	if !m.web {
		return syscall.EACCES
	}
	_, e := invoke(0x245, uintptr(m.Ticket), 0, 0, 0)
	return e
}
func (m Message) PollLocal(fd int32, mask uint32) (uint32, error) {
	if !m.web || fd < 0 || fd >= 128 {
		return 0, syscall.EBADF
	}
	v, e := invoke(0x246, uintptr(m.Ticket), uintptr(fd), uintptr(mask), 0)
	return uint32(v), e
}
func (m Message) Key(va uint64) (uint64, error) {
	if !m.web || m.PID != 3 || va&3 != 0 {
		return 0, syscall.EINVAL
	}
	v, e := invoke(0x247, uintptr(m.Ticket), uintptr(va), 0, 0)
	return uint64(v), e
}
func Word(offset uint64) (uint32, error) {
	if offset&3 != 0 {
		return 0, syscall.EINVAL
	}
	v, e := invoke(0x248, uintptr(offset), 0, 0, 0)
	return uint32(v), e
}

// WaitResult publishes part of the reserved result page for this TID. The
// page offset includes the 64-byte control area, which is never writable.
func WaitResult(tid, offset uint64, b []byte) error {
	if tid == 0 || tid > 64 || offset < 64 || offset >= 4096 || len(b) == 0 || uint64(len(b)) > 4096-offset {
		return syscall.EINVAL
	}
	n, e := invoke(0x249, uintptr(tid), uintptr(offset), uintptr(unsafe.Pointer(&b[0])), uintptr(len(b)))
	runtime.KeepAlive(b)
	if e != nil {
		return e
	}
	if int(n) != len(b) {
		return syscall.EIO
	}
	return nil
}
