// Package guest executes the allocation-free, local first hop of a native
// service call. The signed launch binding supplies the actual task, thread,
// image generation and the name-to-handle namespace, never user pointers.
package guest

import "unsafe"

// Entry borrows a 32-word request or a four-word lifecycle record on the carrier stack.
// An application cannot nominate the frame, gateway or principal.
//
//export glenda_entry
func Entry(words, address uint64) uint64 {
	if address == 0 || address&7 != 0 || address > ^uint64(0)-255 {
		return 1
	}
	// Application requests always enter through the fixed 32-word path.
	// Only the trusted scheduler selects this shorter invocation.
	if words == 4 {
		return depart(*(*[4]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&address))))
	}
	if words != 32 {
		return 1
	}
	p := (*[32]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&address)))
	if p[0] == 0 || p[1] == 0 || p[2] == 0 || p[3] == 0 || p[5] < 8 || p[5] > 64 {
		return 1
	}
	if p[6] == 42 {
		// File.read has a single out range. The memory adapter verifies
		// the lease and snapshots the actual number of bytes transferred.
		p[14], p[15], p[16] = 22, 0, 0
		if p[4] != 1 || p[5] != 36 || narrow(p, 16) == 0 || scalar(p, 20) != 7 {
			return 0
		}
		p[14] = 0
		unixResult(p, call(p[0], 0, 21, scalar(p, 28), p[7], narrow(p, 16), 0))
		return 0
	}
	if p[6] == 43 {
		// The startup authority admits this route only for the initial
		// native Go image. No Unix identity or file table is involved.
		p[14], p[15], p[16] = 22, 0, 0
		if p[4] == 0 || p[5] != 40 {
			return 0
		}
		p[14] = 0
		unixResult(p, call(p[0], 43, p[4], p[7], p[8], p[9], p[10]))
		return 0
	}
	if !dispatch(p) {
		p[14], p[15], p[16] = 9, 0, 0
	}
	return 0
}
