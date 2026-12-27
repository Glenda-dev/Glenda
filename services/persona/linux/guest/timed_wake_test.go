//go:build glendaguest

package guest

import "testing"

func TestTimedWakeContinuation(t *testing.T) {
	oldGate, oldTrace := ringGate, traceAll
	defer func() { ringGate, traceAll = oldGate, oldTrace }()
	traceAll = false
	for _, isa := range [][4]uint64{{62, xAX, 202, 2}, {183, 40, 98, 4}, {243, 49, 98, 4}, {258, 43, 98, 4}} {
		var ready page
		ready[1], ready[64], ready[473] = isa[0], 0x20000, 11
		ready[ready.argreg()] = 0x10000
		ready[isa[1]] = isa[2]
		original := task{active: true, started: true, blocked: true, awoken: true, waitnr: 98,
			futexAddr: 0x10000, futexMask: 0xffffffff, deadline: 500}
		now, reads := uint64(499), 0
		ringGate = func(h, op, a, b, c, d uint64) uint64 {
			if h != 0 || op != 7 || a|b|c|d != 0 {
				t.Fatal("unexpected service", h, op)
			}
			reads++
			return now
		}
		for _, block := range []func(*page, *task){
			func(p *page, x *task) { p[473] = 3 }, func(p *page, x *task) { x.awoken = false },
			func(p *page, x *task) { x.futexShared = true }, func(p *page, x *task) { x.alarm = 1 },
			func(p *page, x *task) { x.deadline = now }, func(p *page, x *task) { x.deadline = now - 1 },
			func(p *page, x *task) { x.filter = 3 }, func(p *page, x *task) { x.rseq.addr = 32 },
		} {
			p, x := ready, original
			block(&p, &x)
			saved, deadline := p, x.deadline
			p.finishWake(&x)
			if p != saved || !x.blocked || x.deadline != deadline || x.waitnr != 98 {
				t.Fatal("lost restart", isa)
			}
		}
		p, x := ready, original
		reads = 0
		p.finishWake(&x)
		p.finishWake(&x)
		if reads != 1 || p[64] != 0x20000+isa[3] || p[p.argreg()] != 0 || p[472] != 1 ||
			x.blocked || x.awoken || x.deadline|x.futexAddr|x.futexMask|x.waitnr != 0 || x.usage != (accounting{}) {
			t.Fatal("timed completion", isa)
		}
	}
}
