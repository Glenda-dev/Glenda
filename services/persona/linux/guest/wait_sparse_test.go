//go:build glendaguest

package guest

import "testing"

func TestWaitSparseMixed(t *testing.T) {
	oldTasks, oldWaiting, oldChanged, gate := tasks, waiting, changedIO, ringGate
	defer func() { tasks, waiting, changedIO, ringGate = oldTasks, oldWaiting, oldChanged, gate }()
	var p page
	const high = uint64(1) << 63
	waiting, changedIO = high|1<<42|1<<31|1<<10|1, high|1<<31|1<<10
	tasks[1] = task{waitnr: 98, awoken: true}
	tasks[32] = task{waitnr: 426}
	tasks[43] = task{waitnr: 101, alarm: 505}
	tasks[64] = task{waitnr: 101, alarm: 501}
	var calls []uint64
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h == 12 && op == 4 && a == waiting&^(1<<10) && b == changedIO {
			p[8], p[9], p[10] = 1<<42, 800, 500
			return 0
		}
		if h == 8 && op == 13 {
			calls = append(calls, a)
			p[10] = 0
			return 0
		}
		t.Fatalf("unexpected call %d/%d args %d %d", h, op, a, b)
		return 0
	}
	got, next := p.filterWaits((waiting&^(1<<10))|4, waiting, 0)
	if got != 1<<42|1<<31|5 || next != 501 || changedIO != 1<<10 || len(calls) != 1 || calls[0] != 64 {
		t.Fatalf("ready=%x next=%d changed=%x signals=%v", got, next, changedIO, calls)
	}
}

func BenchmarkWaitSet(b *testing.B) {
	oldTasks, oldWaiting, oldChanged, gate := tasks, waiting, changedIO, ringGate
	defer func() { tasks, waiting, changedIO, ringGate = oldTasks, oldWaiting, oldChanged, gate }()
	var p page
	for i := 1; i <= 64; i++ {
		tasks[i] = task{waitnr: 101, deadline: 900}
	}
	changedIO = 0
	for _, tc := range []struct {
		name        string
		mask, ready uint64
	}{
		{"low", 1, 0}, {"high", 1 << 63, 0}, {"four", 0x8000000100010001, 0},
		{"sixteen", 0x8888888888888888, 0}, {"full", ^uint64(0), 0}, {"ready", ^uint64(0), ^uint64(0)},
	} {
		b.Run(tc.name, func(b *testing.B) {
			waiting = tc.mask
			ringGate = func(h, op, a, c, d, e uint64) uint64 {
				p[8], p[9], p[10] = tc.ready, 900, 500
				return 0
			}
			b.ReportAllocs()
			for b.Loop() {
				if mask, next := p.filterWaits(waiting, 0, 0); mask != tc.ready || next != 900 {
					b.Fatal(mask, next)
				}
			}
		})
	}
}
