//go:build !glendaguest

package guest

// HostGate emulates the resident gateway in serialized native tests.
var HostGate func(gate, handle, op, a, b, c, d uint64) uint64

func call(gate, handle, op, a, b, c, d uint64) uint64 {
	return HostGate(gate, handle, op, a, b, c, d)
}
