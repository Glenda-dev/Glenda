//go:build glendaguest

package guest

import "testing"

func TestWordRegistrationRace(t *testing.T) {
	for enabled := uint64(0); enabled < 3; enabled++ {
		exerciseRegistration(t, enabled)
	}
}
func exerciseRegistration(t *testing.T, enabled uint64) {
	saved, gate := tasks, ringGate
	mask, events, old, regs := futexQueued, waiting, changedIO, registrations
	defer func() {
		tasks, ringGate = saved, gate
		futexQueued, waiting, changedIO, registrations = mask, events, old, regs
	}()
	const addr = 0x123000
	for _, change := range []string{"before", "during", "remap", "fault", "after"} {
		var p page
		p[21], p[488] = 64, enabled
		tasks = [65]task{}
		s := &tasks[64]
		*s = task{active: true, leader: 1, started: true}
		waiting, futexQueued, changedIO, registrations = 0, 0, 0, [65]uint64{}
		reads, armed, cancelled := 0, false, 0
		ringGate = func(h, op, a, b, c, d uint64) uint64 {
			switch {
			case h == 0 && op == 20 && a == 17:
				return 27
			case h == 0 && op == 20 && a == 18 && b == addr && c == 27:
				reads++
				if armed && enabled != 0 && d != 64 || (!armed || enabled == 0) && d != 0 {
					t.Fatal("wrong publication slot", enabled, d, reads)
				}
				if change == "before" || armed && change == "during" {
					return 44
				}
				if armed && change == "remap" {
					return ^uint64(115)
				}
				if armed && change == "fault" {
					return ^uint64(13)
				}
				return 42
			case h == 12 && op == 1 && reads == 1:
				return 437
			case h == 12 && op == 2 && a == 437:
				armed = true
				return 0
			case h == 12 && op == 3 && a == 437 && armed:
				cancelled++
				return 0
			}
			t.Fatalf("wrong ordering %s %d %d %d", change, h, op, a)
			return 0
		}
		rc := p.futex(s, addr, 128, 42, 0, 0, 0)
		if change == "fault" && rc != -14 || change != "fault" && rc != -11 {
			t.Fatal(change, "unexpected result", rc)
		}
		if enabled != 0 {
			p.settleFutex()
			if change == "after" {
				if p[490] != 0 || (p[491] != 0) != (enabled == 2) {
					t.Fatal("lost interest", enabled, p[490], p[491])
				}
			} else if p[490] != 1<<63 || p[491] != 0 {
				t.Fatal("stale interest", enabled, p[490], p[491])
			}
			p[490], p[491] = 0, 0
		}
		switch change {
		case "before":
			if reads != 1 || armed || cancelled != 0 {
				t.Fatal("mismatch armed an event")
			}
		case "after":
			s.waitnr = 98
			if reads != 2 || !s.blocked || futexQueued != 1<<63 || waiting != futexQueued {
				t.Fatal("registration not visible")
			}
			// An ignored signal can withdraw the event before the waiter
			// retries the trap. The futex key must survive until then.
			if p.cancelWait() < 0 || cancelled != 1 {
				t.Fatal("cancel event")
			}
			p[21] = 1
			if p.futex(&tasks[1], addr, 129, 1, 0, 0, 0) != 1 ||
				p.futex(&tasks[1], addr, 129, 1, 0, 0, 0) != 0 || p[471] != 1<<63 {
				t.Fatal("lost or duplicate wake")
			}
			p[21], s.blocked = 64, false
			if p.futex(s, addr, 128, 42, 0, 0, 0) != 0 || reads != 2 {
				t.Fatal("wake retried compare")
			}
		default:
			if reads != 2 || cancelled != 1 || p[475] != 1 {
				t.Fatal(change, "missing rollback")
			}
		}
		if waiting|futexQueued|registrations[64]|s.futexAddr != 0 || s.blocked || s.awoken {
			t.Fatal(change, "stale state")
		}
	}
}

func TestWakeContinuation(t *testing.T) {
	trace := traceAll
	defer func() { traceAll = trace }()
	for _, isa := range [][4]uint64{{62, xAX, 202, 2}, {183, 40, 98, 4}, {243, 49, 98, 4}, {258, 43, 98, 4}} {
		traceAll = false
		var ready page
		ready[1], ready[64], ready[473] = isa[0], 0x20000, 1
		ready[ready.argreg()] = 0x10000
		ready[isa[1]] = isa[2]
		original := task{active: true, started: true, blocked: true, awoken: true, waitnr: 98,
			futexAddr: 0x10000, futexMask: 0xffffffff, futexShared: true}
		for _, block := range []func(*page, *task){
			func(p *page, x *task) { p[473] = 0 }, func(p *page, x *task) { x.alarm = 2 },
			func(p *page, x *task) { x.filter = 1 }, func(p *page, x *task) { x.exiting = true },
			func(p *page, x *task) { x.rseq.addr = 32 }, func(p *page, x *task) { x.deadline = 1 },
			func(p *page, x *task) { p[isa[1]]++ }, func(p *page, x *task) { traceAll = true },
		} {
			p, x := ready, original
			block(&p, &x)
			saved := p
			p.finishWake(&x)
			if p != saved || !x.blocked || !x.awoken {
				t.Fatal("escaped slow path", isa)
			}
			traceAll = false
		}
		p, x := ready, original
		p.finishWake(&x)
		p.finishWake(&x)
		if p[64] != 0x20000+isa[3] || p[p.argreg()] != 0 || p[472] != 1 ||
			x.blocked || x.awoken || x.futexShared || x.futexAddr|x.futexMask|x.waitnr != 0 {
			t.Fatal("bad continuation", isa)
		}
	}
}

func TestMoveInterestAndWake(t *testing.T) {
	saved, gate, mask := tasks, ringGate, futexQueued
	defer func() { tasks, ringGate, futexQueued = saved, gate, mask }()
	const from, to = 0x12000, 0x15000
	tasks = [65]task{}
	tasks[64] = task{active: true, leader: 1, waitnr: 98, futexAddr: from, futexMask: 1}
	futexQueued = 1 << 63
	var p page
	p[21], p[488] = 1, 2
	published := false
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h != 0 || op != 20 || a != 19 || b != 64 || c != to || d != 0 ||
			tasks[64].futexAddr != from || published {
			t.Fatal("moved before publication or duplicate", h, op, a, b, c, d)
		}
		published = true
		return 0
	}
	if p.futex(&tasks[1], from, 131, 0, 1, to, 0) != 1 || !published {
		t.Fatal("missing move")
	}
	p.settleFutex()
	if p[491] != 1<<63 || p[490] != 0 || tasks[64].futexAddr != to {
		t.Fatal("misplaced interest")
	}
	p[491] = 0
	if p.futex(&tasks[1], from, 129, 1, 0, 0, 0) != 0 ||
		p.futex(&tasks[1], to, 129, 1, 0, 0, 0) != 1 ||
		p.futex(&tasks[1], to, 129, 1, 0, 0, 0) != 0 {
		t.Fatal("lost or duplicate wake")
	}
	p.settleFutex()
	if p[490] != 1<<63 || p[491] != 0 {
		t.Fatal("stale interest")
	}
}
