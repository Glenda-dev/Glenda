//go:build !glendaguest

package guest

import "testing"

func TestReadProbe(t *testing.T) {
	var now uint64
	HostGate = func(_, h, op, _, _, _, _ uint64) uint64 {
		if h != 0 || op != 7 {
			t.Fatalf("unexpected call %d/%d", h, op)
		}
		return now
	}
	defer func() { HostGate = nil }()
	var p page
	p[21] = 2
	var term terminal
	term.virtual = true
	term.cc[6], term.cc[5] = 3, 1
	term.inbound.push('a')
	probe := func(want uint64) {
		t.Helper()
		if got := term.operate(4, &p, loan{}, 1|16<<16|1<<32, 0); got != want {
			t.Fatalf("probe at %d: got %d, want %d", now, got, want)
		}
	}
	probe(0)
	if term.deadline[2] != 0 || term.deadline[1] != 100000000 {
		t.Fatal("wrong timer owner")
	}
	now = 80000000
	term.inbound.push('b')
	probe(0)
	now = 100000000
	probe(0)
	now = 180000000
	probe(1)
	p[21] = 1
	term.pending = 42
	term.operate(5, &p, loan{}, 1, 0)
	if term.pending != 42 || term.deadline[1] != 0 {
		t.Fatal("cancellation consumed signal or leaked a timer")
	}
	term.pending = 0
	term.cc[6] = 0
	term.discard()
	probe(0)
	now += 100000000
	probe(1)
}
