//go:build glenda

package platform

import (
	"bytes"
	"runtime"
	"syscall"
	"unsafe"
)

const webRegionLimit = 128
const webPlanLimit = 16384

// WebMove contains the checked, local CPU layout and image closure. Its
// Plan contains only logical thread metadata and address-space records.
// Saved contexts use GMG1 separately. Stop witnesses never leave the node.
type WebMove struct {
	Movement
	Point uint64
	Plan  []byte
}

func WebMovement(manager uint64, plan []byte) (*WebMove, error) {
	if manager == 0 || len(plan) > webPlanLimit {
		return nil, syscall.EINVAL
	}
	b := make([]byte, 128+webPlanLimit)
	copy(b[128:], plan)
	n, e := invoke(0x250, uintptr(manager), uintptr(unsafe.Pointer(&b[0])), uintptr(len(plan)), uintptr(len(b)))
	if e != nil {
		return nil, e
	}
	if n == 0 || n > webPlanLimit {
		return nil, syscall.EPROTO
	}
	m := &WebMove{Point: le.Uint64(b[120:]), Plan: b[128 : 128+n : 128+n]}
	for i := range m.Profile {
		m.Profile[i] = le.Uint64(b[8*i:])
	}
	copy(m.Build[:], b[64:96])
	copy(m.Backing[:], b[96:112])
	m.Epoch = le.Uint64(b[112:])
	if m.Profile[2] > 65536 || m.Profile[2] == 0 || m.Point == 0 || m.Epoch == 0 || m.Backing == [16]byte{} || len(plan) > 0 && !bytes.Equal(plan, m.Plan) {
		return nil, syscall.EPROTO
	}
	return m, nil
}
func (m *WebMove) Stop(pid, tid uint64) ([]byte, [3]uint64, error) {
	buf := make([]byte, 24+352+m.Profile[2])
	w, e := m.snapshot(0x251, pid, tid, buf)
	if e != nil {
		return nil, w, e
	}
	return buf[24:], w, nil
}
func (m *WebMove) Install(pid, tid uint64, ctx []byte) ([3]uint64, error) {
	return m.snapshot(0x252, pid, tid, append(make([]byte, 24), ctx...))
}
func (m *WebMove) Resume(pid, tid, gen uint64, w [3]uint64) error {
	_, e := invoke(0x253, uintptr(pid), uintptr(tid), uintptr(unsafe.Pointer(&w)), uintptr(gen))
	runtime.KeepAlive(&w)
	return e
}
func (m *WebMove) InspectStart(pid, tid, gen uint64) (bool, bool) {
	v, e := invoke(0x254, uintptr(pid), uintptr(tid), 0, uintptr(gen))
	return v == 1, e == nil && v <= 1
}
func (m *WebMove) Retire(pid, tid uint64, w [3]uint64) error {
	_, e := invoke(0x255, uintptr(pid), uintptr(tid), uintptr(unsafe.Pointer(&w)), 0)
	runtime.KeepAlive(&w)
	return e
}
func (m *WebMove) Regions(pid uint64) ([][4]uint64, error) {
	var b [webRegionLimit][4]uint64
	n, e := invoke(0x256, uintptr(pid), uintptr(unsafe.Pointer(&b)), unsafe.Sizeof(b), 0)
	if e != nil {
		return nil, e
	}
	if n == 0 || n > uintptr(len(b)) {
		return nil, syscall.EPROTO
	}
	return b[:n], nil
}
func (m *WebMove) Bind(pid, va, n, flags, off, manager, alloc, join, mode uint64) error {
	args := [8]uint64{va, n, flags, off, manager, alloc, join, mode}
	_, e := invoke(0x257, uintptr(pid), uintptr(unsafe.Pointer(&args)), unsafe.Sizeof(args), 0)
	runtime.KeepAlive(&args)
	return e
}
func (m *WebMove) Unfreeze() error {
	_, e := invoke(0x258, 0, 0, 0, 0)
	return e
}
func (m *WebMove) Drain() error {
	_, e := invoke(0x259, 0, 0, 0, 0)
	return e
}
