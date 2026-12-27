package asyncfile

import (
	"testing"

	"glenda/services/management/control/migration"
	"glenda/services/network/portal"
)

func TestLargeProcessTable(t *testing.T) {
	from, to := portal.Peer{Node: 1, Boot: 11}, portal.Peer{Node: 2, Boot: 12}
	e, err := New(Config{Local: 1, Provider: 2, PID: 2, Epoch: 11, FSHandles: 100000})
	if err != nil {
		t.Fatal(err)
	}
	tab, err := e.newBindings(from, to)
	if err != nil || tab.table.Len() != 100003 {
		t.Fatal(err)
	}
	e.catalog.Store(tab)
	for _, number := range []uint64{42, 1<<32 | 42, 99999<<32 | 42} {
		if !e.canOpen(number) {
			t.Fatalf("unreachable alias %d", number)
		}
	}
	for _, h := range []uint64{0, 7, 43, 44, 45, 100000<<32 | 42, 99999<<32 | 43} {
		if e.canOpen(h) {
			t.Fatalf("unissued FS handle %d", h)
		}
	}
	cut, err := e.HandleCut(migration.Peer(from), migration.Peer(to))
	if err != nil || cut != tab.table.Seal() {
		t.Fatal(err)
	}
	from.Boot++
	if _, err = e.HandleCut(migration.Peer(from), migration.Peer(to)); err == nil {
		t.Fatal("changed boot rebound old grants")
	}
}
