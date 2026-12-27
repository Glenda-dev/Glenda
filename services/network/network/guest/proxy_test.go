//go:build glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

// Exercise the dispatcher through the usual resident loan. Never call the
// mocked IP stack on a private method, a poll, or an accepted stream I/O.
func TestPortalStream(t *testing.T) {
	h := &networkHost
	h.t = t
	var pin runtime.Pinner
	pin.Pin(&h.p)
	pin.Pin(&h.loan[0])
	defer pin.Unpin()
	defer func() { proxy = streamSlot{}; started = false; h.t = nil; h.steps = nil }()
	started = true
	h.p[0], h.p[2], h.p[3] = 1, uint64(uintptr(unsafe.Pointer(&h.loan[0]))), 4096
	h.steps = []networkStep{
		{"getoption", [4]uint64{11, 1}, 0},
		{"bind", [4]uint64{11, 8080}, 0},
		{"socket", [4]uint64{1}, 12},
		{"setoption", [4]uint64{12, 1, 1}, 0},
		{"close", [4]uint64{12}, 0},
		{"close", [4]uint64{11}, 0},
	}
	call := func(op, a, b, c, want uint64) {
		t.Helper()
		h.p[4], h.p[5], h.p[6], h.p[7] = a, b, c, 0
		got := Entry(op, uint64(uintptr(unsafe.Pointer(&h.p))))
		if got != want {
			t.Fatalf("op=%d got=%d want=%d", op, int64(got), int64(want))
		}
	}
	const peer = 0x0a410001babe
	call(66, 55, peer, 0, denied)
	call(64, 0, 0, 0, 0)
	call(64, 0, 0, 0, denied)
	call(3, 11, 8080, 0, 0)
	call(65, 0, 0, 0, again)
	call(11, 11, 8, 0, 0)
	call(65, 0, 0, 0, 11)
	call(12, 11, 0, 0, again)
	call(66, 55, peer, 0, 0)
	call(66, 56, peer, 0, denied)
	call(7, 11, 5, 0, 1)
	call(12, 11, 0, 0, 12)
	call(7, 11, 5, 0, 0)
	call(12, 11, 0, 0, again)
	call(8, 12, 1, 0, peer)
	call(67, 56, 8, 0, denied)
	copy(h.loan[:], "test")
	call(67, 55, 4, 0, 4)
	call(6, 12, 4090, 0, invalid)
	call(6, 12, 3, 2, 3)
	call(18, 12, 0, 0, 4)
	call(6, 12, 1, 0, 1)
	call(6, 12, 4, 0, 3)
	if string(h.loan[:3]) != "est" {
		t.Fatal("consumption")
	}
	call(6, 12, 4, 0, again)
	call(69, 55, 0, 0, 0)
	call(67, 55, 4, 0, denied)
	call(6, 12, 4, 0, 0)
	call(5, 12, 1025, 0, 1024)
	call(5, 12, 1, 0, again)
	call(7, 12, 0x2005, 0, 0x2001)
	call(70, 55, 0, 0, again)
	call(16, 12, 1, 1, 0)
	call(2, 12, 0, 0, 0)
	call(70, 55, 0, 0, again)
	call(68, 55, 1024, 0, 1024)
	call(70, 55, 0, 0, again)
	call(71, 55, 0, 0, 2)
	call(71, 55, 0, 0, 0)
	call(70, 55, 0, 0, 12)
	call(70, 55, 0, 0, denied)
	call(2, 11, 0, 0, 0)
	call(66, 56, peer, 0, denied)
	if len(h.steps) != 0 {
		t.Fatal("unreleased handles")
	}
}
