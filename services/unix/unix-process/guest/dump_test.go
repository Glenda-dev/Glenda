package guest

import "testing"

func TestDumpPolicyTracksMemoryOwner(t *testing.T) {
	var ns namespace
	var p [512]uint64
	check := func(slot, op, a, b, c, d uint64, want int64) {
		t.Helper()
		p[21], p[4], p[5], p[6], p[7] = slot, a, b, c, d
		if got := ns.dispatch(op, &p); got != want {
			t.Fatalf("slot %d op %d args %v got %d want %d", slot, op, p[4:8], got, want)
		}
	}
	get := func(slot uint64, want int64) {
		t.Helper()
		check(slot, 23, 0, 0, 0, 0, want)
		p[17] = 42
		check(1, 18, slot, 0, 0, 0, live)
		if p[17] != uint64(1-want) {
			t.Fatal("proc snapshot diverged", slot, p[17])
		}
	}
	check(1, 1, 0, 0, 0, 0, 1)
	get(1, 1)
	check(1, 2, 17, 0, 0, 0, 2)
	check(2, 2, 0, 0, 2, 0, 3)
	check(3, 23, 1, 0, 0, 0, 0)
	get(3, 0)
	get(2, 0)
	get(1, 1)
	for _, n := range []uint64{2, 1 << 32, ^uint64(0)} {
		check(2, 23, 1, n, 0, 0, -22)
		get(3, 0)
	}
	check(3, 2, 17, 0, 0, 0, 4)
	check(2, 23, 1, 1, 0, 0, 0)
	get(3, 1)
	get(4, 0)
	check(4, 15, 2, 0, 0, 0, -22)
	get(4, 0)
	check(4, 15, 0, 0, 0, 0, 0)
	get(4, 1)
	check(4, 15, 1, 0, 0, 0, 0)
	get(4, 0)
	check(3, 16, 10, 0, 11, 0, 0) // real IDs alone do not clear the flag
	get(2, 1)
	check(3, 16, 10, 10, 11, 0, 0)
	get(2, 0)
	check(2, 23, 1, 1, 0, 0, 0)
	check(2, 16, 0, 0, 0, 11, 0)
	get(3, 0)
	check(2, 19, 3, 0, 0, 0, 0)
	check(2, 15, 0, 0, 0, 0, 0)
	get(2, 0)
	check(1, 2, 17, 0, 0, 0, 5) // slot 3 now holds an independent child
	get(3, 1)
}
