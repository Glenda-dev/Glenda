package guest

import "testing"

func TestLifecycle(t *testing.T) {
	var ns namespace
	var p [512]uint64
	check := func(slot, op, a, b, c uint64, expected int64) {
		t.Helper()
		p[21], p[4], p[5], p[6] = slot, a, b, c
		if r := ns.dispatch(op, &p); r != expected {
			t.Fatalf("slot %d op %d = %d, want %d", slot, op, r, expected)
		}
	}
	check(1, 1, 0, 0, 0, 1)
	check(1, 2, 17, 0, 0, 2)
	check(1, 8, 2, 2, 0, 0)
	check(1, 5, 2, 0, 0, -11)
	check(1, 11, ^uint64(1), 19, 0, 0)
	check(2, 12, 0, 0, 0, 19)
	check(2, 14, 19, 0, 0, 0)
	check(1, 5, 2, 2, 1, 2)
	if p[9] != 19<<8|127 {
		t.Fatal("stop status")
	}
	check(1, 11, 2, 18, 0, 0)
	check(2, 2, 17, 0, 0, 3)
	check(2, 4, 0x700, 0, 0, 0)
	check(3, 6, 0, 0, 0, 3)
	if p[9] != 1 {
		t.Fatal("adoption")
	}
	check(1, 5, 2, 0, 1, 2)
	if p[9] != 0x700 {
		t.Fatal("status")
	}
	check(1, 5, 2, 0, 1, -10)
	check(1, 2, 17, 0, 0, 4)
	check(1, 11, 2, 9, 0, -3)
}

func TestSchedulerChildProbe(t *testing.T) {
	var ns namespace
	var p [512]uint64
	check := func(slot, op, a, b, c, d uint64, want int64) {
		t.Helper()
		p[21], p[4], p[5], p[6], p[7] = slot, a, b, c, d
		if got := ns.dispatch(op, &p); got != want {
			t.Fatalf("slot %d op %d: got %d want %d", slot, op, got, want)
		}
	}
	check(1, 1, 0, 0, 0, 0, 1)
	check(1, 2, 0, 0, 0, 0, 2)
	check(1, 2, 0, 0, 0, 0, 3)
	check(1, 5, 2, 0, 0, 0, -11)
	before := p[12]
	check(3, 4, 0, 0, 0, 0, 0)
	check(3, 13, 0, 0, 0, 0, 0)
	if p[12] == before || p[9] != 0 {
		t.Fatal("missing child change or spurious SIGCHLD")
	}
	check(3, 13, 1, 1, 2, 0, -11)
	check(2, 14, 19, 0, 0, 0, 0)
	check(1, 13, 1, 1, 2, 0, -11)
	check(1, 13, 1, 1, 2, 2, 2)
	check(1, 5, 2, 2, 1, 0, 2)
	check(1, 11, 2, 18, 0, 0, 0)
	check(2, 13, 1, 1, 2, 8, 2)
	check(2, 4, 0x500, 0, 0, 0, 0)
	check(2, 13, 1, 1, 2, 0, 2)
	check(1, 5, 2, 0, 1, 0, 2)
	if p[9] != 0x500 {
		t.Fatal("incorrect child status")
	}
}

func TestAsyncOwnerPermissions(t *testing.T) {
	var ns namespace
	var p [512]uint64
	ns.procs[1] = process{pid: 1, state: live}
	owner := &ns.procs[2]
	*owner = process{pid: 42, state: live, uid: 200, euid: 200}
	p[21], p[4], p[5], p[6] = 1, 42, 100, 100
	if ns.dispatch(20, &p) != -1 || owner.pending != 0 {
		t.Fatal("stale owner credentials")
	}
	p[6] = 200
	if ns.dispatch(20, &p) != 0 || owner.pending != 1<<28 || owner.senders[29] != 0 {
		t.Fatal("missing kernel SIGIO")
	}
	owner.state = zombie
	if ns.dispatch(20, &p) != -3 {
		t.Fatal("notified dead owner")
	}
	owner.pid = 43
	owner.state = live
	if ns.dispatch(20, &p) != -3 {
		t.Fatal("recycled slot")
	}
}
