//go:build glendaguest

package guest

import "testing"

func TestParallelEligibility(t *testing.T) {
	saved := tasks
	defer func() { tasks = saved }()
	tasks = [65]task{}
	var p page
	p[21], p[320] = 2, 1
	tasks[2] = task{active: true, peerReady: true, leader: 1}
	tasks[1] = task{active: true, peerReady: true}
	tasks[3] = task{active: true, peerReady: true, leader: 1}
	tasks[4] = task{active: true, peerReady: true, leader: 5}
	p.offerPeers(15)
	if p[321] != 4 {
		t.Fatal("round robin or capacity", p[321])
	}
	p[320] = 7
	p.offerPeers(15)
	if p[321] != 5 {
		t.Fatal("wrong thread group", p[321])
	}
	for _, exclude := range []func(*task){
		func(x *task) { x.exiting = true }, func(x *task) { x.blocked = true },
		func(x *task) { x.pendingPeer.op = 2 }, func(x *task) { x.rseq.addr = 4096 },
		func(x *task) { x.peerReady = false }, func(x *task) { x.alarm = 3 },
		func(x *task) { x.setTid = 1 }, func(x *task) { x.waitnr = 1 },
		func(x *task) { x.parent = 2 }, func(x *task) { x.active = false },
	} {
		x := tasks[3]
		exclude(&tasks[3])
		p.offerPeers(14)
		if p[321] != 0 {
			t.Fatal("unsafe offer")
		}
		tasks[3] = x
	}
}

func TestParallelReceipt(t *testing.T) {
	saved := tasks
	defer func() { tasks = saved }()
	tasks = [65]task{}
	tasks[1] = task{active: true}
	tasks[2] = task{active: true, leader: 1}
	tasks[3] = task{active: true, leader: 1}
	tasks[4] = task{active: true, leader: 5}
	var p page
	p[21], p[320], p[322] = 1, 2, 2
	p[324], p[325] = 2, 73
	p[332], p[333], p[334] = 59, 4, 4096
	for _, slot := range []uint64{0, 1, 2, 4, 5, 65} {
		p[331] = slot
		if p.collectPeers() || tasks[1].usage.group.user != 0 {
			t.Fatal("accepted invalid group", slot)
		}
	}
	p[331] = 3
	if !p.collectPeers() || p[322] != 0 || tasks[3].pendingPeer.args[0] != 4096 || tasks[3].pendingPeer.op != 4 ||
		tasks[2].usage.thread.user != 73 || tasks[3].usage.thread.user != 59 || tasks[1].usage.group.user != 132 {
		t.Fatal("receipt lost or mischarged")
	}
	p[322] = 2
	if p.collectPeers() || tasks[1].usage.group.user != 132 {
		t.Fatal("overwrote outstanding trap")
	}
}
