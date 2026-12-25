package execution

import "testing"

func TestEntry(t *testing.T) {
	if Entry(1, 0) != 0 || Entry(2, 1) != 0 {
		t.Fatal("invalid request")
	}
	for i := uint64(0); i < 64; i++ {
		if Entry(1, ^uint64(0)<<i) != i+1 {
			t.Fatal(i)
		}
	}
	if testing.AllocsPerRun(100, func() { Entry(1, 1<<63) }) != 0 {
		t.Fatal("allocation")
	}
}

func TestReservation(t *testing.T) {
	f := Fact{Identity: Identity{1, 1, 0, 1}, Sequence: 1, Ready: true}
	r, ok := Reserve(f.Identity, 10, 100, 20)
	if !ok {
		t.Fatal()
	}
	for _, bad := range []Fact{
		{Identity: Identity{1, 2, 0, 1}, Sequence: 1, Ready: true},
		{Identity: Identity{1, 1, 1, 1}, Sequence: 1, Ready: true},
		{Identity: Identity{1, 1, 0, 2}, Sequence: 1, Ready: true},
		{Identity: f.Identity, Sequence: 1, Ready: false},
		{Identity: f.Identity, Sequence: 1, Ready: true, OrdinaryPermit: true},
	} {
		if _, ok := r.Plan(10, bad); ok {
			t.Fatal(bad)
		}
	}
	want := func(now uint64, g Grant) {
		t.Helper()
		got, ok := r.Plan(now, f)
		if got != g || ok != (g.ID != 0) {
			t.Fatalf("at %d got %+v want %+v", now, got, g)
		}
	}
	want(9, Grant{})
	want(10, Grant{1, 1, 20, 110})
	want(10, Grant{})
	if r.Settle(2, 10, true) || r.Settle(1, 10, false) || !r.Settle(1, 0, false) {
		t.Fatal()
	}
	want(11, Grant{2, 1, 20, 110})
	if !r.Settle(2, 7, true) || r.Settle(2, 7, true) {
		t.Fatal()
	}
	want(18, Grant{})
	f.Sequence++
	want(19, Grant{3, 2, 13, 110})
	if !r.Settle(3, 36, true) {
		t.Fatal()
	}
	f.Sequence++
	want(110, Grant{})
	want(210, Grant{4, 3, 17, 310})
	if !r.Settle(4, 1, true) {
		t.Fatal()
	}
	f.Sequence++
	want(508, Grant{5, 4, 2, 510})
}

func TestExhaustion(t *testing.T) {
	f := Fact{Identity: Identity{1, 1, 0, 1}, Sequence: 1, Ready: true}
	max := ^uint64(0)
	if _, ok := Reserve(f.Identity, max, 1, 1); ok {
		t.Fatal()
	}
	r, _ := Reserve(f.Identity, 0, 10, 2)
	if _, ok := r.Plan(max, f); ok {
		t.Fatal()
	}
	r, _ = Reserve(f.Identity, 0, 10, 2)
	r.last = max
	if _, ok := r.Plan(0, f); ok {
		t.Fatal()
	}
}
