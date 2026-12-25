//go:build !glendaguest

package guest

import "unsafe"

// HostGate emulates the resident gateway in serialized native tests.
var HostGate func(gate, handle, op, a, b, c, d uint64) uint64

func call(gate, handle, op, a, b, c, d uint64) uint64 {
	return HostGate(gate, handle, op, a, b, c, d)
}

// Reset simulates a fresh resident module for a new host test session.
func Reset() { tty = terminal{}; pairs = [16]pair{} }

// Call exercises the same dispatcher using a bounded native slice.
func Call(op uint64, p *[512]uint64, buf []byte) uint64 {
	p[3] = uint64(len(buf))
	return dispatch(op, (*page)(p), loan{unsafe.Pointer(unsafe.SliceData(buf))})
}
