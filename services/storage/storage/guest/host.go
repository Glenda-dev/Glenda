//go:build !glendaguest

package guest

import "unsafe"

// HostGate emulates the resident gateway in serialized native tests.
var HostGate func(gate, handle, op, a, b, c, d uint64) uint64

func call(gate, handle, op, a, b, c, d uint64) uint64 {
	return HostGate(gate, handle, op, a, b, c, d)
}

// Call supplies bounded memory in serialized driver simulations.
func Call(op, gate uint64, disk []byte, marks *[8192]byte) uint64 {
	if len(disk) != volumeBytes || marks == nil {
		return fault
	}
	return CallVolume(op, gate, disk, marks[:])
}

// CallVolume verifies both grants for a serialized, variable-size volume.
func CallVolume(op, gate uint64, disk, marks []byte) uint64 {
	if len(marks) != len(disk)/(8*block) {
		return fault
	}
	return dispatch(op, volume{base: unsafe.Pointer(unsafe.SliceData(disk)), marks: unsafe.Pointer(unsafe.SliceData(marks)), gate: gate}, uint64(len(disk)))
}

func (d volume) committed(seq uint32, n uint64) {}
