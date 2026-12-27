//go:build !glendaguest

package guest

import "testing"

func TestWaitSparseMixed(t *testing.T) {
	old, gate := requests, HostGate
	defer func() { requests, HostGate = old, gate }()
	var p page
	reads := 0
	HostGate = func(_, h, op, a, _, _, _ uint64) uint64 {
		if h != clock || op != 1 || a != 1 {
			t.Fatal("unexpected provider")
		}
		reads++
		return 500
	}
	requests = [65]request{}
	requests[1] = request{active: true, armed: true, timed: true, deadline: 900}
	requests[2] = request{active: true, armed: true, timed: true, deadline: 501}
	requests[33] = request{active: true, armed: true, won: true}
	requests[62] = request{active: true, armed: false}
	requests[64] = request{active: true, armed: true, timed: true, deadline: 700}
	const ready = 1<<32 | 1<<48 | 1<<61
	if p.filter(ready|1|1<<63, 0) != 0 || p[8] != ready || p[9] != 700 || p[10] != 500 || reads != 1 {
		t.Fatalf("ready=%x next=%d now=%d reads=%d", p[8], p[9], p[10], reads)
	}
}

func BenchmarkWaitSet(b *testing.B) {
	old, gate := requests, HostGate
	defer func() { requests, HostGate = old, gate }()
	var p page
	HostGate = func(_, h, op, a, _, _, _ uint64) uint64 { return 500 }
	for _, tc := range []struct {
		name        string
		mask, ready uint64
	}{
		{"low", 1, 0}, {"high", 1 << 63, 0}, {"four", 0x8000000100010001, 0},
		{"sixteen", 0x8888888888888888, 0}, {"full", ^uint64(0), 0}, {"ready", ^uint64(0), ^uint64(0)},
	} {
		b.Run(tc.name, func(b *testing.B) {
			due := uint64(900)
			if tc.ready != 0 {
				due = 0
			}
			for i := 1; i <= 64; i++ {
				requests[i] = request{active: true, armed: true, timed: true, deadline: 900, won: tc.ready != 0}
			}
			b.ReportAllocs()
			for b.Loop() {
				if p.filter(tc.mask, 0) != 0 || p[8] != tc.ready || p[9] != due {
					b.Fatal(p[8], p[9])
				}
			}
		})
	}
}

// A deadline forces a final descriptor probe even before its next recheck.
// A local producer may also pull this probe forward without expiring the timer.
func TestWaitProbeAtDeadline(t *testing.T) {
	old, gate := requests, HostGate
	defer func() { requests, HostGate = old, gate }()
	var p page
	const high = uint64(1) << 63
	for _, tc := range []struct{ now, changed, ready, winner uint64 }{
		{499, 0, 1, 0}, {499, high, 1, 1}, {500, 0, 1, 1}, {500, 0, 0, 2},
	} {
		requests[64] = request{active: true, armed: true, timed: true, watching: true, generation: 9, probe: 800, deadline: 500}
		var winner, probes uint64
		HostGate = func(_, h, op, a, b, c, d uint64) uint64 {
			switch {
			case h == clock && op == 1:
				return tc.now
			case h == event && op == 3 && a == 64 && b == 9:
				probes++
				p[8], p[9], p[10] = 7, 1, 1
				return 0
			case h == files && op == 21 && c == 64 && d == 7:
				return tc.ready
			case h == clock && op == 4 && tc.winner == 2 && probes == 1:
				return 1
			case h == event && op == 4 && a == 64 && b == 9:
				winner = 2
				if c == 7 {
					winner = 1
				}
				return winner
			}
			t.Fatal("unexpected provider call", tc, h, op)
			return 0
		}
		if p.filter(high, tc.changed) != 0 || winner != tc.winner || (p[8] == high) != (tc.winner != 0) ||
			(tc.winner == 0 && (p[9] != 500 || probes != 0)) || (tc.winner != 0 && probes != 1) {
			t.Fatal(tc, winner, p[8], p[9], probes)
		}
	}
}
