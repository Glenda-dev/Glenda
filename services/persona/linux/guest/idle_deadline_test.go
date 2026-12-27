//go:build glendaguest

package guest

import "testing"

func TestDeadlineOnlySelection(t *testing.T) {
	oldTasks, oldWaiting, oldChanged, oldRegs, gate := tasks, waiting, changedIO, registrations, ringGate
	defer func() {
		tasks, waiting, changedIO, registrations, ringGate = oldTasks, oldWaiting, oldChanged, oldRegs, gate
	}()
	var p page
	const now, due = uint64(1000000), uint64(90000000)
	var quiet bool
	var listed, pending, next uint64
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		switch {
		case h == 10 && op == 5:
			if quiet {
				p[8] = 1
			}
		case h == 8 && op == 13:
			if a != 0 {
				p[10] = 0
				return 0
			}
			p[8], p[9], p[12], p[13] = 3, pending, 0, 0
			return listed
		case h == 12 && op == 4:
			p[8], p[9], p[10] = 0, next, now
		default:
			t.Fatalf("unexpected gate %d/%d", h, op)
		}
		return 0
	}
	reset := func() {
		quiet, listed, pending, next = true, 0, 0, due
		p = page{}
		p[8], p[21], p[320], p[492] = 1, 1, 4, 1
		waiting, changedIO = 3, 0
		tasks = [65]task{}
		for i := 1; i <= 2; i++ {
			registrations[i] = uint64(i)
			tasks[i] = task{active: true, blocked: true, waitnr: 101, deadline: due + uint64(i-1)*20000000}
		}
		tasks[2].waitnr = 115
	}
	expect := func(name string, hint, reply uint64) {
		t.Helper()
		if status := p.schedule(); status != 2 || p[8] != hint || p[492] != reply {
			t.Fatalf("%s status=%d deadline=%d reply=%d", name, status, p[8], p[492])
		}
	}
	reset()
	expect("two timers", due, 2)
	expect("reply is single use", now+5000000, 0)
	reset()
	tasks[2].alarm = now + 20000000
	expect("earlier alarm", tasks[2].alarm, 2)
	for name, change := range map[string]func(){
		"no offer":             func() { p[492] = 0 },
		"occupied slot":        func() { p[321] = 4 },
		"missing provider":     func() { quiet = false },
		"pending":              func() { pending = 2 },
		"failed task list":     func() { listed = ^uint64(4) },
		"missing registration": func() { registrations[2] = 0 },
		"unlisted task":        func() { tasks[3].active = true },
		"not blocked":          func() { tasks[2].blocked = false },
		"invalid deadline":     func() { tasks[1].deadline = 0 },
		"provider late":        func() { next = due + 1 },
		"no deadline":          func() { next = 0 },
		"futex":                func() { tasks[2].waitnr = 98 },
		"ring":                 func() { tasks[2].waitnr = 426 },
	} {
		reset()
		change()
		expect(name, now+5000000, 0)
	}
	reset()
	tasks[2].waitnr = 73
	expect("descriptor", now+1000000, 0)
	reset()
	next = now + 1
	quiet = false
	expect("never extend earlier retry", next, 0)
}
