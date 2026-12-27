//go:build glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestCPUSet(t *testing.T) {
	var p page
	var loan [64]byte
	var pin runtime.Pinner
	pin.Pin(&loan)
	defer pin.Unpin()
	p[2], p[21] = uint64(uintptr(unsafe.Pointer(&loan[0]))), 1
	copied := false
	ids := [...]uint64{1, 63, 64, 255}
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h == 0 && op == 20 && a == 12 {
			p[12], p[13] = uint64(len(ids)), 256
			return ids[b]
		}
		if h == 0 && op == 4 && a == 9 && b == 0 && c == 32 {
			copied = true
			return 0
		}
		if h == 8 && op == 17 {
			return ^uint64(2)
		}
		t.Fatal("unexpected gate")
		return ^uint64(21)
	}
	defer func() { ringGate = nil }()
	if p.schedAffinity(0, 8, 9) != -22 || p.schedAffinity(0, 33, 9) != -22 || p.schedAffinity(55, 32, 9) != -3 || copied {
		t.Fatal("invalid affinity query")
	}
	if n := p.schedAffinity(0, 128, 9); n != 32 || !copied || p.word(0) != 1<<63|2 || p.word(8) != 1 || p.word(16) != 0 || p.word(24) != 1<<63 {
		t.Fatal("sparse mask", n, loan)
	}
	copied = false
	ids[3] = 64
	if p.schedAffinity(0, 32, 9) != -5 || copied {
		t.Fatal("duplicate CPU")
	}
}
