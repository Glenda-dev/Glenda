package migration

import (
	"slices"
	"testing"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

func fixtureHandles() (HandleScope, portal.Binding) {
	scope := HandleScope{Root: Ref{ID: ID{Issuer: 11, Serial: 6}, Sub: 2}, Actor: ID{Issuer: 11, Serial: 2}, Partition: ID{Issuer: 11, Serial: 9}, Generation: 3, ClientEpoch: 17}
	b := portal.Binding{Actor: portal.ID(scope.Actor), Partition: portal.ID(scope.Partition), Branch: portal.ID{Issuer: 12, Serial: 31}, BranchGen: 2,
		Object: portal.Ref{ID: portal.ID{Issuer: 12, Serial: 7}, Sub: 3}, OwnerGen: 1, Protocol: "glenda.io.AsyncFile@1.0.0", Methods: []uint32{1, 5}}
	return scope, b
}

func TestHandleCut(t *testing.T) {
	scope, b := fixtureHandles()
	f := []uint64{0x1_0000_002a, 42}
	table, err := NewHandleTable(scope, []HandleGroup{{f, b}})
	if err != nil {
		t.Fatal(err)
	}
	copyTable, err := NewHandleTable(scope, []HandleGroup{{[]uint64{42}, b}, {[]uint64{f[0]}, b}})
	if err != nil || copyTable.Seal() != table.Seal() || table.Seal() == (Digest{}) {
		t.Fatal("grouping became identity", err)
	}
	b.Methods[0] = 2
	f[0] = 43
	got, err := table.Resolve(scope.Actor, scope.Partition, 42, 1)
	if err != nil || !slices.Equal(got.Methods, []uint32{1, 5}) {
		t.Fatal(got, err)
	}
	got.Methods[1] = 3
	for _, p := range []struct {
		actor, partition ID
		handle           uint64
		method           uint32
	}{
		{scope.Actor, scope.Partition, 42, 3}, {scope.Actor, scope.Partition, 43, 5},
		{ID{Issuer: 12, Serial: 2}, scope.Partition, 42, 1}, {scope.Actor, scope.Actor, 42, 1},
	} {
		if _, err := table.Resolve(p.actor, p.partition, p.handle, p.method); err != control.ErrDenied {
			t.Fatal("unissued binding", p)
		}
	}
	var entries []any
	for i := 0; i < table.Len(); i++ {
		v, err := table.Handle(i)
		if err != nil || v.Handle != uint64(i)<<32|42 || !slices.Equal(v.Methods, []uint32{1, 5}) {
			t.Fatal("unstable handle", i, v, err)
		}
		entries = append(entries, v)
	}
	if _, err = table.Handle(2); err == nil {
		t.Fatal("out-of-bounds entry")
	}
	wire, err := (Record{Kind: HandleKind, Owner: scope.Root, Generation: scope.Generation, Parts: 1, Cut: 2, Entries: entries}).MarshalBinary()
	if err != nil {
		t.Fatal(err)
	}
	rec, err := ParseRecord(wire)
	if err != nil || len(rec.Entries) != 2 || rec.Entries[1].(Handle).Handle != 0x1_0000_002a {
		t.Fatal("kind 7", err)
	}
	changed, err := NewHandleTable(scope, []HandleGroup{{[]uint64{42, 0x1_0000_002a}, b}})
	if err != nil || changed.Seal() == table.Seal() {
		t.Fatal("method ceiling omitted from digest")
	}
}

func TestInvalidHandleScope(t *testing.T) {
	s, b := fixtureHandles()
	for _, numbers := range [][]uint64{nil, {0}, {7, 8, 7}} {
		if _, err := NewHandleTable(s, []HandleGroup{{numbers, b}}); err == nil {
			t.Fatal("accepted", numbers)
		}
	}
	b.Actor.Serial++
	if _, err := NewHandleTable(s, []HandleGroup{{[]uint64{1}, b}}); err != control.ErrDenied {
		t.Fatal("mixed actors", err)
	}
}
