package guest

import (
	"testing"
	"unsafe"
)

func TestLease(t *testing.T) {
	p := new(page)
	call := func(op, a, b, c, d uint64) uint64 {
		p.header[4], p.header[5], p.header[6], p.header[7] = a, b, c, d
		return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
	}
	const counts = 2<<32 | 19
	if call(1, 1, 100, 200, 19) != 0 || call(3, 1, 0, 0, 0) != invalid {
		t.Fatal("empty commit")
	}
	for _, r := range [][3]uint64{{101, 200, counts}, {100, 201, counts}, {100, 200, counts + 1}, {100, 200, 3<<32 | 19}} {
		if call(2, 1, r[0], r[1], r[2]) != quota {
			t.Fatal("over budget", r)
		}
	}
	for i := 0; i < 2; i++ {
		if call(2, 1, 100, 200, counts) != 0 || call(3, 1, 0, 0, 0) != 0 {
			t.Fatal("duplicate")
		}
	}
	if call(2, 1, 99, 200, counts) != busy || call(4, 2, 0, 0, 0) != stale {
		t.Fatal("changed reservation")
	}
	if call(5, 1, 0, 0, 0) != 0 || p.header[8] != 100 || p.header[9] != 200 || p.header[10] != counts || p.header[11] != 1 {
		t.Fatal("missing charge")
	}
	if call(4, 1, 0, 0, 0) != 0 || call(1, 1, 1, 1, 1) != stale || call(1, 2, 1, 1, 1) != 0 {
		t.Fatal("release")
	}
}
