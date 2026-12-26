//go:build glendaguest

package guest

import "testing"

func TestEmptySessionRing(t *testing.T) {
	first, second, serial := tasks[1], tasks[2], lastSessionRing
	defer func() { tasks[1], tasks[2], lastSessionRing = first, second, serial }()
	parent, child := &tasks[1], &tasks[2]
	*parent = task{active: true, sessionRing: firstSessionRing}
	lastSessionRing = firstSessionRing
	const session = ^uint64(2)
	if parent.emptyRing(0, session) != int64(firstSessionRing) ||
		parent.emptyRing(1, 1) != -13 || parent.emptyRing(0, 0) != -126 ||
		parent.emptyRing(2, session) != -95 {
		t.Fatal("invalid session or command handling")
	}
	id := parent.emptyRing(1, 0)
	*child = *parent
	if id <= int64(firstSessionRing) || child.emptyRing(0, 0xfffffffd) != id ||
		child.emptyRing(11, uint64(id)) != 0 || child.emptyRing(7, session) != 0 {
		t.Fatal("empty session inheritance")
	}
	if child.emptyRing(3, session) != 0 || parent.emptyRing(0, session) != -128 ||
		child.emptyRing(0, uint64(id)) != -128 {
		t.Fatal("revocation did not reach both holders")
	}
	if child.emptyRing(1, 0) == id || parent.emptyRing(0, session) != -128 ||
		child.emptyRing(0, uint64(id)) != -126 || child.emptyRing(0, session) <= 0 {
		t.Fatal("new session affected the previous holder")
	}
	lastSessionRing = 1<<31 - 1
	if child.emptyRing(1, 0) != -28 {
		t.Fatal("recycled a session ID")
	}
}
