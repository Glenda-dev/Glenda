//go:build glendaguest

package guest

import _ "unsafe"

//go:linkname call glenda_gate
func call(gate, handle, op, a, b, c, d uint64) uint64

const resident = true
