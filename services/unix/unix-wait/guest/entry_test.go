//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"

	ev "glenda/services/executive/event/guest"
	tm "glenda/services/executive/time/guest"
	ipc "glenda/services/unix/communication/guest"
	fs "glenda/services/unix/unix-files/guest"
)

func TestResidentWait(t *testing.T) {
	var pin runtime.Pinner
	defer pin.Unpin()
	var records [22]page
	var buf [4 << 20]byte
	pin.Pin(&records)
	pin.Pin(&buf)
	var now, probes, controlCalls uint64
	p := &records[12]
	p[21] = 64
	entry := func(h, op, a, b, c, d uint64) uint64 {
		record := &records[h]
		record[0], record[2], record[3], record[21] = 1, uint64(uintptr(unsafe.Pointer(&buf))), 4<<20, p[21]
		record[4], record[5], record[6], record[7] = a, b, c, d
		arg := uint64(uintptr(unsafe.Pointer(record)))
		var rc uint64
		switch h {
		case files:
			if op == 21 {
				probes++
			}
			rc = fs.Entry(op, arg)
		case 11:
			rc = ipc.Entry(op, arg)
		case event:
			controlCalls++
			rc = ev.Entry(op, arg)
		case clock:
			controlCalls++
			rc = tm.Entry(op, arg)
		case 12:
			rc = Entry(op, arg)
		default:
			t.Fatal("unexpected provider", h)
		}
		if h != 11 {
			copy(p[7:19], record[7:19])
		}
		return rc
	}
	HostGate = func(_, h, op, a, b, c, d uint64) uint64 { return entry(h, op, a, b, c, d) }
	fs.HostGate = HostGate
	tm.HostGate = func(_, h, op, _, _, _, _ uint64) uint64 {
		if h != 0 || op != 7 {
			t.Fatal("unexpected clock request")
		}
		return now
	}
	defer func() { HostGate = nil; fs.HostGate = nil; tm.HostGate = nil }()
	check := func(want int64, h, op, a, b, c, d uint64) {
		t.Helper()
		if got := int64(entry(h, op, a, b, c, d)); got != want {
			t.Fatalf("service %d op %d: got %d, want %d", h, op, got, want)
		}
	}
	begin := func(deadline uint64) uint64 {
		g := entry(12, 1, deadline, 0, 0, 0)
		if int64(g) <= 0 {
			t.Fatal("wait creation failed", int64(g))
		}
		return g
	}
	const bit = 1 << 63
	filter := func(expect, next uint64) {
		t.Helper()
		check(0, 12, 4, bit|2, 0, 0, 0)
		if p[8] != expect|2 || p[9] != next {
			t.Fatalf("mask %x next %d, want %x %d", p[8], p[9], expect|2, next)
		}
	}
	now = 100
	check(3|4<<32, 9, 20, 0, 0, 0, 0)
	prior := requests[64]
	check(0, 12, 5, 0, 3, 1, 3)
	check(4, 12, 5, 0, 4, 4, 3)
	check(32, 12, 5, 0, 999, 1, 3)
	check(-22, 12, 5, 0, 4, 65536, 3)
	check(-116, 12, 5, 1, 4, 4, 3)
	if probes != 3 || controlCalls != 0 || prior != requests[64] {
		t.Fatal("snapshot mutated wait state")
	}
	g := begin(now + 100)
	check(-116, 12, 5, 0, 4, 4, 3)
	check(-116, 12, 5, g, 4, 4, 3)
	check(32, 12, 5, g, 999, 1, 0)
	check(-9, 12, 5, g, 999, 1, 1)
	check(0, 12, 5, g, 3, 1, 0)
	check(1, 9, 4, 4, 1, 0, 0)
	check(1, 12, 2, g, 0, 0, 0) // level changed during registration
	check(1, 12, 3, g, 0, 0, 0)
	check(1, 9, 3, 3, 1, 0, 0)
	old := g
	g = begin(now + 100)
	check(-116, 12, 3, old, 0, 0, 0)
	check(0, 12, 2, g, 0, 0, 0)
	check(-16, 12, 2, g, 0, 0, 0)
	check(-16, 12, 5, g, 3, 1, 0)
	filter(0, now+100)
	now += 100
	filter(bit, 0)
	filter(bit, 0) // scheduler skipped this task once
	check(2, 12, 3, g, 0, 0, 0)
	g = begin(0)
	check(0, 12, 5, g, 3, 1, 1)
	check(0, 12, 2, g, 0, 0, 0)
	before := probes
	for i := 0; i < 1000; i++ {
		filter(0, now+recheckInterval)
	}
	if probes != before {
		t.Fatal("busy recheck")
	}
	check(1, 9, 4, 4, 1, 0, 0)
	p[21] = 1
	// Exit releases the scheduler caller's table before schedule()
	// checks another slot's pipe. It must remain available for fork.
	check(0, 9, 16, 0, 0, 0, 0)
	now += recheckInterval
	filter(bit, 0)
	p[21] = 64
	check(0, 9, 14, 1, 0, 0, 0)
	p[21] = 1
	check(0, 9, 16, 0, 0, 0, 0)
	p[21] = 64
	check(1, 12, 3, g, 0, 0, 0)
	check(1, 9, 3, 3, 1, 0, 0)
	g = begin(0)
	check(0, 12, 5, g, 3, 1, 0)
	check(0, 9, 2, 3, 0, 0, 0)
	check(0, 9, 2, 4, 0, 0, 0)
	check(3|4<<32, 9, 20, 0, 0, 0, 0)
	check(1, 12, 2, g, 0, 0, 0) // replacement cannot satisfy old registration
	check(1, 12, 3, g, 0, 0, 0)
	// One free byte suffices for ordinary POLLOUT, not an atomic write.
	check(8191, 9, 4, 4, 8191, 0, 0)
	g = begin(0)
	check(4, 12, 5, g, 4, 4, 0)
	check(0, 12, 5, g, 4, 4|4096<<16, 2)
	check(0, 12, 2, g, 0, 0, 0)
	filter(0, now+recheckInterval)
	check(4095, 9, 3, 3, 4095, 0, 0)
	// Local consumer activity wakes an atomic writer before the next tick.
	check(0, 12, 4, bit, bit, 0, 0)
	if p[8] != bit {
		t.Fatal("missed early readiness")
	}
	filter(bit, 0)
	check(1, 12, 3, g, 0, 0, 0)
	check(0, 9, 16, 0, 0, 0, 0)
}

// Measure the scheduler's negative path with one sampled instant and every
// slot asleep. Timer registration, dispatch assembly and user traps are excluded.
func BenchmarkFilterSleeping(b *testing.B) {
	var p page
	saved := requests
	defer func() { requests = saved; HostGate = nil }()
	HostGate = func(_, h, op, a, _, _, _ uint64) uint64 {
		if h != clock || op != 1 || a != 1 {
			b.Fatal("unexpected call", h, op)
		}
		return 500
	}
	for i := 1; i <= 64; i++ {
		requests[i] = request{active: true, armed: true, timed: true, deadline: uint64(1000 + i)}
	}
	b.ReportAllocs()
	for b.Loop() {
		if p.filter(^uint64(0), 0) != 0 || p[8] != 0 || p[9] != 1001 {
			b.Fatal("bad mask or deadline")
		}
	}
}
