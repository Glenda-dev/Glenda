//go:build glendaguest

package guest

import "testing"

func TestParallelEligibility(t *testing.T) {
	saved := tasks
	defer func() { tasks = saved }()
	tasks = [65]task{}
	var p page
	p[21], p[320] = 2, 2
	for i := 1; i <= 64; i++ {
		tasks[i] = task{active: true, peerReady: true, started: true}
	}
	p.offerPeers(15)
	if p[322] != 4 {
		t.Fatal("round robin or capacity", p[322])
	}
	p[320], p[321] = 256, 1<<63|1<<3
	p.offerPeers(^uint64(0))
	if p[322] != ^uint64(1<<63|1<<3|2) {
		t.Fatal("offered an owned slot", p[322])
	}
	for _, exclude := range []func(*task){
		func(x *task) { x.exiting = true }, func(x *task) { x.blocked = true },
		func(x *task) { x.rseq.addr = 4096 },
		func(x *task) { x.peerReady = false }, func(x *task) { x.alarm = 3 },
		func(x *task) { x.setTid = 1 }, func(x *task) { x.waitnr = 1 },
		func(x *task) { x.parent = 2 }, func(x *task) { x.active = false },
	} {
		x := tasks[3]
		exclude(&tasks[3])
		p.offerPeers(14)
		if p[322] != 0 {
			t.Fatal("unsafe offer")
		}
		tasks[3] = x
	}
}

func TestPermitLocalCalls(t *testing.T) {
	saved, trace := tasks, traceAll
	defer func() { tasks, traceAll = saved, trace }()
	tasks[64] = task{active: true, started: true, tgid: 745, leader: 1}
	for _, test := range [][5]uint64{{62, 0, 0, 186, 39}, {183, 8, 0, 178, 172}, {243, 17, 10, 178, 172}, {258, 11, 4, 178, 172}} {
		var p page
		p[1] = test[0]
		p.authorizeLocal(64)
		if p[325] != 1<<63 || p[391] != 745 || [4]uint64(p[456:460]) != [4]uint64(test[1:]) {
			t.Fatal("wrong identity ABI", test)
		}
	}
	for _, exclude := range []func(*task){
		func(x *task) { x.filter = 1 }, func(x *task) { traceAll = true }, func(x *task) { x.started = false },
		func(x *task) { x.rseq.addr = 1 }, func(x *task) { x.alarm = 1 }, func(x *task) { x.waitnr = 1 },
	} {
		var p page
		prev := tasks[64]
		exclude(&tasks[64])
		p.authorizeLocal(64)
		if p[325] != 0 {
			t.Fatal("policy bypass")
		}
		traceAll = false
		tasks[64] = prev
	}
}

func TestPermitLocalCredentials(t *testing.T) {
	saved, trace := tasks, traceAll
	defer func() { tasks, traceAll = saved, trace }()
	traceAll = false
	tasks[2] = task{active: true, started: true, uid: 1000, euid: 1001, gid: 2000, egid: 2001}
	tasks[3], tasks[5] = tasks[2], tasks[2]
	tasks[3].euid = 3000
	for _, arch := range []uint64{62, 183, 243, 258} {
		var p page
		p[1] = arch
		p.authorizeLocal(2)
		p.authorizeLocal(3)
		p.authorizeLocal(5)
		ops := [4]uint64{174, 175, 176, 177}
		if arch == 62 {
			ops = [4]uint64{102, 107, 104, 108}
		}
		if p[470] != 2|16 {
			t.Fatal("different credential received immediate", p[470])
		}
		for i, id := range [4]uint64{1000, 1001, 2000, 2001} {
			if p[466+i] != ops[i]<<32|id {
				t.Fatal("identity", arch, i)
			}
		}
		p[470] = 0
		p.authorizeLocal(3)
		if p[470] != 4 || p[467] != ops[1]<<32|3000 {
			t.Fatal("old identity retained")
		}
		p[470], tasks[3].filter = 0, 1
		p.authorizeLocal(3)
		if p[470] != 0 {
			t.Fatal("filtered immediate")
		}
		tasks[3].filter = 0
	}
}

func TestWakeSelection(t *testing.T) {
	saved := unserved
	defer func() { unserved = saved }()
	var p page
	const high = uint64(1) << 63
	for _, mode := range []uint64{0, 1, 3, 7} {
		for capacity := uint64(0); capacity <= 2; capacity++ {
			unserved = 0
			p[320], p[471], p[473], p[474] = capacity, high, mode, 0
			actual := p.wakeCandidates(3|high, 0)
			if mode&2 != 0 && (capacity == 2 || capacity == 1 && mode == 7) {
				if actual != high || p[474] != 1 {
					t.Fatal("expected a wake offer", mode, capacity, actual)
				}
			} else if actual != 3|high || p[474] != 0 {
				t.Fatal("unexpected wake priority", mode, capacity, actual)
			}
		}
	}
	// Two different dependency chains can wake repeatedly. Neither
	// may jump ahead of all other still unserved tasks in this round.
	unserved = 3
	p[320], p[471], p[473], p[474] = 2, high, 7, 0
	if next := p.wakeCandidates(3|high, 0); next != 3 || p[474] != 0 {
		t.Fatal("repeated priority for served task", next)
	}
	if next := p.wakeCandidates(2|high, 0); next != 2 || unserved != 2 {
		t.Fatal("ineligible task retained", next)
	}
	if next := p.wakeCandidates(2|high, high); next != high || p[474] != 1 {
		t.Fatal("pending signal hidden", next)
	}
	p[471], p[474] = 2, 0
	if next := p.wakeCandidates(1|high, 2); next != 1|high || unserved != 1|high || p[474] != 0 {
		t.Fatal("new round admitted ineligible wake", next)
	}
}

func TestRefillHint(t *testing.T) {
	var p page
	p[320], p[321], p[322], p[398] = 4, 2, 1, 1
	for _, mask := range []uint64{0, 1, 2, 3, 1 << 63, 1<<63 | 3} {
		p.suggestRefill(mask, 64)
		if p[398] != 1 {
			t.Fatal("offered or in-flight candidate selected twice")
		}
	}
	for _, off := range []int{398, 320, 483} {
		old := p[off]
		if off == 483 {
			p[off] = 1
		} else {
			p[off] = 0
		}
		p.suggestRefill(7, 64)
		if p[398] == 2 {
			t.Fatal("unauthorized refill")
		}
		p[off] = old
	}
	p.suggestRefill(7, 64)
	if p[398] != 2 || p[322] != 1 || p[321] != 2 {
		t.Fatal("lost regular candidate")
	}
}

func TestAsyncRefill(t *testing.T) {
	saved := tasks
	defer func() { tasks = saved }()
	tasks = [65]task{}
	var p page
	p[21], p[320], p[321], p[398] = 1, 4, 2, 1
	for i := 1; i <= 64; i++ {
		tasks[i] = task{active: true, started: true, peerReady: true, flushTicket: uint64(i)}
	}
	// Pending and parked receipts have identical ownership. Neither may
	// receive a bare offer, immediate syscall authorization or extra turn.
	p[493] = 1
	p.offerPeers(^uint64(0))
	p.authorizeLocal(64)
	p.suggestRefill(^uint64(0), 1)
	if p[322] != 0 || p[325] != 0 || p[398] != 1 {
		t.Fatal("suspended peer offered")
	}
	for i := uint64(3); i <= 64; i++ {
		bit := uint64(1) << (i - 1)
		tasks[i].flushTicket = 0
		tasks[i].affinity[0] = 8
		p[398], p[493] = 1, 1
		p.suggestRefill(^uint64(0), 1)
		if p[398] != 2 {
			t.Fatal("lost independent selection", i)
		}
		p[493] = 2
		p.offerPeers(^uint64(0))
		if p.refillCandidates(^uint64(0)) != bit || p[322] != 0 {
			t.Fatal("wrong supplemental mask", i)
		}
		p[392] = 4
		if p.chooseCPU(&tasks[i].affinity) != 0 {
			t.Fatal("ignored affinity", i)
		}
		p[392] = 8
		if p.chooseCPU(&tasks[i].affinity) != 4 {
			t.Fatal("lost eligible lane", i)
		}
		tasks[i].flushTicket = i
	}
}
