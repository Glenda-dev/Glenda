//go:build glendaguest

package guest

import "testing"

func TestCycleWitness(t *testing.T) {
	const tag = 0x474c4359434c4531
	caller, peer := &tasks[1], &tasks[2]
	oldCaller, oldPeer := *caller, *peer
	defer func() { *caller, *peer, ringGate = oldCaller, oldPeer, nil }()
	*caller = task{active: true}
	*peer = task{active: true, leader: 1}
	ringGate = func(h, op, tid, b, c, d uint64) uint64 {
		if h != 8 || op != 17 {
			t.Fatal("unexpected lookup")
		}
		if tid == 42 {
			return 2
		}
		return ^uint64(2)
	}
	var p page
	p[21], p[22], p[320], p[321], p[481] = 1, 41, 1, 2, 1
	reject := func(tag, tid, token uint64) {
		t.Helper()
		if p.process(caller, 124, tag, tid, token, 0, 0) != 0 || p[485]|p[486]|p[487] != 0 {
			t.Fatal("invalid witness or yield result")
		}
	}
	reject(tag, 42, 9)
	p[484] = 1
	reject(0, 42, 9)
	reject(tag, 42, 0)
	reject(tag, 41, 9)
	reject(tag, 43, 9)
	reject(tag, 1<<32|42, 9)
	p[321] = 0
	reject(tag, 42, 9)
	p[321] = 2
	peer.leader = 3
	reject(tag, 42, 9)
	peer.leader = 1
	peer.active = false
	reject(tag, 42, 9)
	peer.active = true
	if p.process(caller, 124, tag, 42, 9, 0, 0) != 0 || p[485] != 2 || p[486] != 42 || p[487] != 9 {
		t.Fatal("missing live sibling")
	}
}
