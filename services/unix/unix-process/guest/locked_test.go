package guest

import "testing"

func TestLockedPagesFollowAddressSpace(t *testing.T) {
	var ns namespace
	var p [512]uint64
	call := func(slot, op, a, b, c uint64, want int64) {
		t.Helper()
		p[21], p[4], p[5], p[6], p[7] = slot, a, b, c, 0
		if got := ns.dispatch(op, &p); got != want {
			t.Fatalf("slot %d op %d got %d, want %d", slot, op, got, want)
		}
	}
	check := func(slot, want uint64) {
		t.Helper()
		call(1, 18, slot, 0, 0, 1)
		if p[17] != want {
			t.Fatalf("slot %d status %#x, want %#x", slot, p[17], want)
		}
	}
	call(1, 1, 0, 0, 0, 1)
	call(1, 25, 0x41, 0, 0, 0)
	call(1, 23, 1, 0, 0, 0)
	call(1, 27, 9, 0, 0, 0)
	call(1, 2, 0, 0, 1, 2)
	worker := p[8]
	check(worker, 9<<32|3)
	call(worker, 27, 1<<26, 0, 0, 0)
	call(1, 27, 1<<26+1, 0, 0, -22)
	check(1, 1<<58|3)
	call(worker, 2, 17, 0, 0, 3)
	child := p[8]
	check(child, 3)
	call(child, 27, 7, 0, 0, 0)
	check(child, 7<<32|3)
	call(child, 15, 1, 0, 0, 0)
	check(child, 1)
	check(worker, 1<<58|3)
	call(worker, 27, 0, 0, 0, 0)
	check(1, 3)
}
