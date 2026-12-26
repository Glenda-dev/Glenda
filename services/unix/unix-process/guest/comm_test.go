package guest

import "testing"

func TestTaskNameIdentityAndInheritance(t *testing.T) {
	var ns namespace
	var p [512]uint64
	check := func(slot, op, a, b uint64, want int64) {
		t.Helper()
		p[21], p[4], p[5], p[6], p[7] = slot, a, b, 0, 0
		if got := ns.dispatch(op, &p); got != want {
			t.Fatalf("op=%d slot=%d got %d want %d", op, slot, got, want)
		}
	}
	check(1, 1, 0, 0, 1)
	check(1, 26, 1, 1, -3)
	check(1, 25, 1, 1<<56, -22)
	check(1, 25, 0x4142, 0, 0)
	check(1, 2, 17, 0, 2)
	child := p[8]
	check(child, 18, child, 0, 1)
	if p[17] != 2 {
		t.Fatal("missing comm flag")
	}
	check(1, 26, child, 1, -3)
	check(1, 26, child, 2, 0)
	if p[8] != 0x4142 || p[9] != 0 {
		t.Fatal("fork lost comm")
	}
	check(child, 25, 0, 0, 0)
	check(child, 26, child, 2, 0)
	if p[8]|p[9] != 0 {
		t.Fatal("empty comm")
	}
	check(child, 15, 1, 0, 0)
	check(child, 18, child, 0, 1)
	if p[17] != 1 {
		t.Fatal("exec must clear the name, keep dump restriction")
	}
	check(child, 26, child, 2, -3)
	check(1, 26, 1, 1, 0)
	if p[8] != 0x4142 {
		t.Fatal("child changed parent comm")
	}
}
