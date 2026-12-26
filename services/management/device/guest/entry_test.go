package guest

import (
	"testing"
	"unsafe"
)

func TestMMIO(t *testing.T) {
	for _, isa := range []uint64{62, 183, 243, 258} {
		p := new(page)
		p.header[1] = isa
		call := func(op, b, c, d uint64) uint64 {
			p.header[4], p.header[5], p.header[6], p.header[7] = 1, b, c, d
			return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
		}
		if call(1, 1<<6|1<<19, 0, 0) != 0 {
			t.Fatal("register")
		}
		other := uint64(rvNetVA)
		if isa == 258 || isa == 243 || isa == 62 {
			other = armNetVA
		}
		for _, bad := range [][3]uint64{
			{blockVA, modernVirtio, 1}, {blockVA, modernVirtio, 0}, {blockVA, modernVirtio ^ 1, 2},
			{blockVA, 0x174726976, 2}, {other, modernVirtio, 1}, {blockVA + 4, modernVirtio, 2},
		} {
			if call(2, bad[0], bad[1], bad[2]) != noDevice || call(4, 0, 0, 0) != 0 {
				t.Fatal("accepted MMIO", bad)
			}
		}
		if call(2, blockVA, modernVirtio, 2) != 6 || call(3, 0, 0, 0) != 0 || call(1, 1<<6|1<<19, 0, 0) != stale {
			t.Fatal("binding lifecycle")
		}
	}
}
