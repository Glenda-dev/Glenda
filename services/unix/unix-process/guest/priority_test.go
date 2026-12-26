package guest

import "testing"

func TestNice(t *testing.T) {
	var ns namespace
	var p [512]uint64
	check := func(slot, op, a, b, c, d uint64, want int64) {
		t.Helper()
		p[21], p[4], p[5], p[6], p[7] = slot, a, b, c, d
		if got := ns.dispatch(op, &p); got != want {
			t.Fatalf("op=%d args=%d/%d/%d/%d got %d want %d", op, a, b, c, d, got, want)
		}
	}
	check(1, 1, 0, 0, 0, 0, 1)
	check(1, 24, 0, 0, 0, 0, 20)
	check(1, 24, 0, 3, 0, 0, -22)
	check(1, 24, 0, 0, 200, 0, -3)
	check(1, 24, 1, 0, 0, 9, 0)
	check(1, 2, 17, 0, 0, 0, 2)
	check(1, 24, 0, 0, 2, 0, 11)
	check(1, 24, 1, 0, 2, 0, -13)
	check(1, 24, 1, 0, 2, 20<<32, 0)
	check(1, 24, 0, 1, 0, 0, 20)
	check(1, 24, 0, 2, 0, 0, 20)
	check(1, 24, 2, 1, 0, 0xffffffc0, 0)
	check(1, 24, 0, 0, 2, 0, 40)
	check(2, 18, 2, 0, 0, 0, live)
	if int64(p[18]) != -20 {
		t.Fatalf("proc snapshot nice=%d", int64(p[18]))
	}
	check(2, 16, 1234, 1234, 1234, 1234, 0)
	check(2, 24, 1, 0, 1, 10, -1)
	check(2, 24, 2, 0, 0, 0, -22)
	check(2, 24, 1, 2, 0, 150, 0)
	check(2, 24, 0, 0, 0, 0, 1)
	check(1, 24, 0, 0, 0, 0, 40)
	check(2, 24, 1, 0, 0, 18, -13)
	check(2, 24, 1, 0, 0, 2<<32|18, 0)
	check(1, 24, 2, 1, 0, 0, 0)
	check(1, 13, 0, 0, 0, 0, 0)
	if p[13] != 0 {
		t.Fatal("stale priority mask")
	}
}

func TestNiceSchedule(t *testing.T) {
	var ns namespace
	ns.procs[1] = process{pid: 1, state: live}
	ns.procs[2] = process{pid: 2, state: live, nice: 5}
	ns.procs[3] = process{pid: 3, state: stopped, nice: -20}
	var counts [4]int
	current := uint64(1)
	for i := 0; i < 4000; i++ {
		r := ns.weighted(current, 3)
		if r < 1 || r > 2 {
			t.Fatal("invalid selection", r)
		}
		current = uint64(r)
		counts[current]++
	}
	if counts[1] < 2950 || counts[1] > 3050 || counts[2] < 950 || counts[3] != 0 {
		t.Fatal("unexpected shares", counts)
	}
	if ns.weighted(1, 0) != -22 || ns.weighted(1, 4) != -3 {
		t.Fatal("accepted non-runnable target")
	}
	for n := int32(-20); n < 19; n++ {
		if weight(n) <= weight(n+1) {
			t.Fatal("non-monotonic weight", n)
		}
	}
}
