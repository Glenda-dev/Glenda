package guest

import "testing"

func TestCreatingThreadDeath(t *testing.T) {
	var ns namespace
	var p [512]uint64
	check := func(slot, op, a, b, c uint64, want int64) {
		t.Helper()
		p[21], p[4], p[5], p[6] = slot, a, b, c
		if got := ns.dispatch(op, &p); got != want {
			t.Fatalf("slot %d op %d got %d want %d", slot, op, got, want)
		}
	}
	check(1, 1, 0, 0, 0, 1)
	check(1, 2, 17, 0, 0, 2)
	check(2, 2, 0, 0, 2, 3)
	check(3, 22, 1, 9, 0, 0)
	check(3, 2, 17, 0, 0, 4)
	check(4, 22, 2, 0, 0, 0)
	check(4, 22, 1, 65, 0, -22)
	check(4, 22, 1, 10, 0, 0)
	check(4, 15, 0, 0, 0, 0) // ordinary exec
	check(4, 22, 2, 0, 0, 10)
	check(2, 19, 3, 0, 0, 0) // thread exits, process stays live
	check(4, 12, 0, 0, 0, 10)
	if p[9] != 3 {
		t.Fatalf("wrong sender %d", p[9])
	}
	check(4, 6, 0, 0, 0, 4)
	if p[9] != 2 {
		t.Fatal("different visible PPID")
	}
	check(2, 2, 0, 0, 2, 5) // reuse slot 3
	check(2, 19, 3, 0, 0, 0)
	check(4, 12, 0, 0, 0, 0)
	check(4, 16, 123, 123, 456, 0)
	check(4, 22, 2, 0, 0, 0)
}
