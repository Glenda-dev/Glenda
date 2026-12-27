//go:build glenda

package platform

import (
	"runtime"
	"syscall"
	"unsafe"
)

// Movement binds a local execution to the exact checked image, CPU profile
// and common BAR identity. Only the application context is transferable.
type Movement struct {
	Profile [8]uint64
	Build   [32]byte
	Backing [16]byte
	Epoch   uint64
}

func LocalMovement(backing [16]byte) (*Movement, error) {
	m := new(Movement)
	_, err := invoke(0x216, 0, 0, uintptr(unsafe.Pointer(m)), unsafe.Sizeof(*m))
	if err != nil {
		return nil, err
	}
	if m.Profile[2] == 0 || m.Profile[2] > 65536 || m.Backing != backing || m.Epoch == 0 {
		return nil, syscall.EPROTO
	}
	return m, nil
}
func (m *Movement) snapshot(op uintptr, pid, tid uint64, b []byte) ([3]uint64, error) {
	var w [3]uint64
	if len(b) != 24+352+int(m.Profile[2]) {
		return w, syscall.EINVAL
	}
	_, err := invoke(op, uintptr(pid), uintptr(tid), uintptr(unsafe.Pointer(&b[0])), uintptr(len(b)))
	if err != nil {
		return w, err
	}
	for i := range w {
		w[i] = le.Uint64(b[8*i:])
	}
	clear(b[:24])
	return w, nil
}
func (m *Movement) Stop(pid, tid uint64) ([]byte, [3]uint64, error) {
	b := make([]byte, 24+352+m.Profile[2])
	w, e := m.snapshot(0x217, pid, tid, b)
	if e != nil {
		return nil, w, e
	}
	return b[24:], w, nil
}
func (m *Movement) Install(pid, tid uint64, ctx []byte) ([3]uint64, error) {
	return m.snapshot(0x218, pid, tid, append(make([]byte, 24), ctx...))
}
func (m *Movement) Resume(pid, tid, gen uint64, w [3]uint64) error {
	_, err := invoke(0x219, uintptr(pid), uintptr(tid), uintptr(unsafe.Pointer(&w)), uintptr(gen))
	runtime.KeepAlive(&w)
	return err
}
func (m *Movement) InspectStart(pid, tid, gen uint64) (bool, bool) {
	v, e := invoke(0x21a, uintptr(pid), uintptr(tid), 0, uintptr(gen))
	return v == 1, e == nil && v <= 1
}
func (m *Movement) Retire(pid, tid uint64, w [3]uint64) error {
	_, err := invoke(0x21b, uintptr(pid), uintptr(tid), uintptr(unsafe.Pointer(&w)), 0)
	runtime.KeepAlive(&w)
	return err
}
func (m *Movement) Regions(pid uint64) ([][4]uint64, error) {
	var b [16][4]uint64
	n, err := invoke(0x21c, uintptr(pid), 2, uintptr(unsafe.Pointer(&b)), unsafe.Sizeof(b))
	if err != nil {
		return nil, err
	}
	if n == 0 || n > uintptr(len(b)) {
		return nil, syscall.EPROTO
	}
	return b[:n], nil
}
func (m *Movement) Bind(pid, va, n, flags, off, manager, alloc, join, mode uint64) error {
	args := [8]uint64{va, n, flags, off, manager, alloc, join, mode}
	_, err := invoke(0x21d, uintptr(pid), 2, uintptr(unsafe.Pointer(&args)), unsafe.Sizeof(args))
	runtime.KeepAlive(&args)
	return err
}

// The private-space profile transfers pages only while stopped. The upper
// bit in the local VA field distinguishes install from export. A shared
// assignment never falls back to this path if a BAR grant fails.
func privatePages(pid, va uint64, data []byte, install bool) error {
	if va >= 1<<31 || len(data) == 0 || len(data) > 192<<10 || (va|uint64(len(data)))&4095 != 0 {
		return syscall.EINVAL
	}
	if install {
		va |= 1 << 31
	}
	_, err := invoke(0x21e, uintptr(pid), 2, uintptr(unsafe.Pointer(&data[0])), uintptr(va)|uintptr(len(data))<<32)
	runtime.KeepAlive(data)
	return err
}

func (*Movement) Flush(uint64, uint64, uint64) error { return syscall.ENOTSUP }
func (*Movement) ReadPage(pid, va uint64, dst []byte) error {
	return privatePages(pid, va, dst, false)
}
func (*Movement) WritePage(pid, va uint64, src []byte) error {
	return privatePages(pid, va, src, true)
}

// AdmissionHold is local to a signed test root. No address or access
// permission crosses the controller interface.
func (*Movement) AdmissionHold(kind uint64) error {
	_, err := invoke(0x21f, 2, 2, uintptr(kind), 0)
	return err
}
