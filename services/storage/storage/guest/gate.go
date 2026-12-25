//go:build glendaguest

package guest

import _ "unsafe"

//go:linkname call glenda_gate
func call(gate, handle, op, a, b, c, d uint64) uint64

// Report a completed durability barrier before exposing any home writes.
// The boot supervisor can observe progress without inspecting block data.
func (d volume) committed(seq uint32, n uint64) {
	call(d.gate, 0, 26, uint64(seq), n, 0, 0)
}
