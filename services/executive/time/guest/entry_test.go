//go:build !glendaguest

package guest

import "testing"

func TestExpiry(t *testing.T) {
	var p [512]uint64
	timers[64] = timer{}
	var now uint64
	HostGate = func(_, h, op, _, _, _, _ uint64) uint64 {
		if h != 0 {
			t.Fatalf("unexpected handle %d", h)
		}
		switch op {
		case 7:
			return now
		case 12:
			return now + 555
		}
		t.Fatalf("unexpected core op %d", op)
		return 0
	}
	defer func() { HostGate = nil }()
	test := func(op, slot, gen, deadline, period uint64, want int64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = slot, gen, deadline, period
		if got := dispatch(op, &p); got != want {
			t.Fatalf("op %d: got %d, want %d", op, got, want)
		}
	}
	test(1, 0, 0, 0, 0, 555)
	test(1, 0, 555, 2, 0, 0)
	if p[8] != 0 {
		t.Fatal("past realtime deadline")
	}
	test(1, 0, 567, 2, 0, 0)
	if p[8] != 12 {
		t.Fatal("realtime conversion", p[8])
	}
	test(1, 1, 14, 1, 0, 0)
	if p[8] != 14 {
		t.Fatal("relative conversion", p[8])
	}
	test(2, 65, 1, 10, 0, -22)
	test(2, 64, 1, 10, 0, 0)
	test(2, 64, 2, 10, 0, -16)
	test(4, 64, 1, 0, 0, 0)
	now = 10
	test(4, 64, 1, 0, 0, 1)
	test(4, 64, 1, 0, 0, -116)
	test(2, 64, 1, 10, 0, -116)
	test(2, 64, 2, 11, 3, 0)
	now = 21
	test(4, 64, 2, 0, 0, 4)
	if p[8] != 23 {
		t.Fatal("period drift", p[8])
	}
	test(3, 64, 1, 0, 0, -116)
	test(3, 64, 2, 0, 0, 0)
	test(4, 64, 2, 0, 0, -116)
}
