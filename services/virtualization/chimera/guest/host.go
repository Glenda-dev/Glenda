//go:build !glendaguest

package guest

import "unsafe"

// HostGate emulates the resident gateway in serialized native tests.
var HostGate func(gate, handle, op, a, b, c, d uint64) uint64

func call(gate, handle, op, a, b, c, d uint64) uint64 {
	return HostGate(gate, handle, op, a, b, c, d)
}

// HostBuffer verifies and borrows the current synchronous staging range.
// The borrow expires when HostGate returns.
func HostBuffer(addr, n uint64) []byte {
	if addr == uint64(uintptr(unsafe.Pointer(&bounce[0]))) && n <= uint64(len(bounce)) {
		return bounce[:n:n]
	}
	if addr != uint64(uintptr(unsafe.Pointer(&staging[0]))) || n > uint64(len(staging)) {
		return nil
	}
	return staging[:n:n]
}

const resident = false
