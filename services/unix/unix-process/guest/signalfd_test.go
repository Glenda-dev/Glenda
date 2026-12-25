package guest

import "testing"

func TestFDSignal(t *testing.T) {
	var ns namespace
	var p [512]uint64
	ns.procs[1] = process{state: live, pid: 1}
	ns.procs[2] = process{state: live, pid: 20, uid: 123}
	ns.post(&ns.procs[1], 10, 20)
	ns.procs[2].uid = 456
	ns.post(&ns.procs[1], 10, 20)
	ns.post(&ns.procs[1], 9, 20)
	ns.post(&ns.procs[1], 19, 20)
	if ns.fdSignal(2, 1, 1<<9, 0, &p) != 1 || ns.fdSignal(2, 1, 1<<9, 1, &p) != -22 || ns.fdSignal(2, 0, 1<<9, 1, &p) != 0 {
		t.Fatal("cross-task peek or consume")
	}
	if ns.fdSignal(1, 0, ^uint64(0), 1, &p) != 10 || p[8] != 20 || p[9] != 123 || p[10] != 0 || ns.fdSignal(1, 0, ^uint64(0), 1, &p) != 0 {
		t.Fatal("sender credentials, coalescing or uncatchable signal")
	}
	ns.procs[2].state = zombie
	ns.procs[2].status = 42 << 8
	ns.post(&ns.procs[1], 17, 20)
	ns.procs[2] = process{}
	if ns.fdSignal(1, 0, 1<<16, 1, &p) != 17 || p[10] != 1 || p[11] != 42 || p[9] != 456 {
		t.Fatal("SIGCHLD must survive reap")
	}
}
