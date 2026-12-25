//go:build !glendaguest

package guest

import (
	"testing"
	"unsafe"
)

func TestSerialBoundsAndHangup(t *testing.T) {
	p := new(page)
	p.h[0], p.h[2], p.h[3] = 9, 4096, 8192
	invoke := func(op, a, b uint64) uint64 {
		p.h[4], p.h[5] = a, b
		return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
	}
	var calls int
	var result uint64
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		calls++
		if g != 9 || h != 0 || op < 8 || op > 9 || d != 0 || c > 1 {
			t.Fatal("wrong core call")
		}
		return result
	}
	t.Cleanup(func() { HostGate = nil })
	if invoke(2, 1, 0) != ioError || invoke(1, 0, 0) != stale || invoke(1, 1, 0) != 0 || invoke(1, 2, 0) != busy || invoke(5, 2, 0) != stale {
		t.Fatal("session")
	}
	for _, q := range [][3]uint64{{2, 0, 0}, {2, 8, 0}, {3, 0, 0}, {3, 8192, 1}, {3, ^uint64(0), 1}, {3, 8191, 2}, {3, 0, 4097}, {4, 256, 1}, {4, 0, 8}} {
		if int64(invoke(q[0], q[1], q[2])) >= 0 {
			t.Fatal("accepted", q)
		}
	}
	p.h[2] = ^uint64(0) - 1
	if invoke(3, 0, 1) != fault || calls != 0 {
		t.Fatal("overflow reached UART")
	}
	p.h[2] = 4096
	result = 2<<56 | 0x1234
	if invoke(2, 1, 0) != ioError || invoke(2, 7, 0) != result {
		t.Fatal("RX count")
	}
	result = 1<<56 | 0x100
	if invoke(2, 7, 0) != ioError {
		t.Fatal("undeclared payload")
	}
	result = 4096
	if invoke(3, 4096, 4096) != result || invoke(4, 0, 7) != ioError {
		t.Fatal("TX count")
	}
	result = 2
	if invoke(4, 0xa0d, 2) != 2 || invoke(3, 0, 12) != 2 {
		t.Fatal("short write")
	}
	if invoke(5, 1, 0) != 0 || invoke(2, 7, 0) != ioError || invoke(1, 1, 0) != stale || invoke(1, 2, 0) != 0 {
		t.Fatal("hangup")
	}
}
