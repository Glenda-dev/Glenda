//go:build !glendaguest

package guest

import "testing"

func TestRingDescriptionLifetime(t *testing.T) {
	var p page
	var table task
	p[21] = 1
	if table.ringFD(&p, 1) != 0 || p[8] == 0 || p[9] != 0 || !table.files[0].cloexec {
		t.Fatal("initial ring")
	}
	key := p[8]
	if table.dup(&p, 0, 1, 0, 0) != 1 || table.files[1].cloexec || table.close(&p, 0) != 0 {
		t.Fatal("dup")
	}
	index := table.files[1].index
	if o := &objects[index]; o.generation<<16|uint64(index) != key || o.refs != 1 || o.kind != ringKind {
		t.Fatal("lost description")
	}
	if table.ringFD(&p, 1) != 0 || p[9] != 1 {
		t.Fatal("reused live ring slot")
	}
	if table.close(&p, 1) != 0 || table.ringFD(&p, 1) != 1 || p[9] != 0 || p[8] == key {
		t.Fatal("generation reuse")
	}
	for i := uint64(2); i < 8; i++ {
		if table.ringFD(&p, 1) != i || p[9] != i {
			t.Fatal("wrong ring slot", i)
		}
	}
	if table.ringFD(&p, 1) != tooMany {
		t.Fatal("slot exhaustion")
	}
	for i := uint64(0); i < 8; i++ {
		if table.close(&p, i) != 0 {
			t.Fatal("release", i)
		}
	}
}

func TestRingGate(t *testing.T) {
	_, call := eventCalls(t)
	call(-22, 34, 1, 1<<63, 0, 0)
	call(3, 34, 0, 1<<63, 0, 0)
	call(ringKind, 17, 3, 0, 0, 0)
	call(1, 11, 3, 1, 0, 0)
	call(4, 10, 3, 0, 0, 0)
	call(0, 2, 3, 0, 0, 0)
	call(-9, 17, 3, 0, 0, 0)
	call(ringKind, 17, 4, 0, 0, 0)
	call(-22, 3, 4, 1, 0, 0)
	call(0, 2, 4, 0, 0, 0)
}

func TestRingReadyEdges(t *testing.T) {
	b, call := eventCalls(t)
	call(3, 35, 0, 0, 0, 0)
	call(4, 34, 0, 1<<63, 0, 0)
	i := tasks[60].files[4].index
	key := objects[i].generation<<16 | uint64(i)
	call(-9, 34, key+(1<<16), 1<<62|1, 0, 0)
	call(-22, 34, key, 1<<62|2, 0, 0)
	call(4, 21, 4, 5, 0, 0)
	b.store64(0, edge|5)
	b.store64(8, 78)
	call(0, 36, 3, 1, 4, 0)
	call(1, 37, 3, 1, 0, 0)
	if b.load64(0) != 4 {
		t.Fatal("initial writable edge")
	}
	call(0, 37, 3, 1, 0, 0)
	publish := func(level uint64) { call(0, 34, key, 1<<62|level, 0, 0) }
	publish(5)
	call(1, 37, 3, 1, 0, 0)
	if b.load64(0) != 1 {
		t.Fatal("new completion")
	}
	// Both queues cross the threshold between two waits.
	publish(0)
	publish(5)
	call(1, 21, 3, 1, 0, 0)
	call(1, 37, 3, 1, 0, 0)
	if b.load64(0) != 5 || b.load64(8) != 78 {
		t.Fatal("lost drain/refill edges")
	}
	publish(5)
	call(0, 37, 3, 1, 0, 0)
	call(5, 10, 4, 0, 0, 0)
	call(0, 2, 4, 0, 0, 0)
	publish(4)
	call(4, 21, 5, 5, 0, 0)
	publish(8)
	call(8, 21, 5, 5, 0, 0)
	call(1, 37, 3, 1, 0, 0)
	if b.load64(0) != 8 {
		t.Fatal("revocation")
	}
	call(0, 2, 5, 0, 0, 0)
	call(-9, 34, key, 1<<62|5, 0, 0)
}

func TestRingForeignOwner(t *testing.T) {
	var p page
	var parent task
	p[21] = 1
	if parent.ringFD(&p, 1) != 0 {
		t.Fatal("setup")
	}
	i := parent.files[0].index
	key := p[8]
	child := parent
	objects[i].refs++
	if parent.poll(&p, 0, 5, 2) != ^uint64(0) || p.updateRing(2, key, 5) != badFD {
		t.Fatal("foreign access")
	}
	if parent.close(&p, 0) != 0 || p.updateRing(1, key, 5) != badFD || child.poll(&p, 0, 5, 2) != 8 {
		t.Fatal("stale owner")
	}
	p[21] = 2
	if child.close(&p, 0) != 0 {
		t.Fatal("child close")
	}
}
