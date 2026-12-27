//go:build glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestCPUSet(t *testing.T) {
	var p page
	var loan [64]byte
	var pin runtime.Pinner
	pin.Pin(&loan)
	defer pin.Unpin()
	p[2], p[21] = uint64(uintptr(unsafe.Pointer(&loan[0]))), 1
	copied := false
	ids := [...]uint64{1, 63, 64, 255}
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h == 0 && op == 20 && a == 12 {
			if c == 1 {
				return ^uint64(21)
			}
			p[12], p[13] = uint64(len(ids)), 256
			return ids[b]
		}
		if h == 0 && op == 4 && a == 9 && b == 0 && c == 32 {
			copied = true
			return 0
		}
		if h == 8 && op == 17 {
			return ^uint64(2)
		}
		t.Fatal("unexpected gate")
		return ^uint64(21)
	}
	defer func() { ringGate = nil }()
	if p.schedAffinity(0, 8, 9) != -22 || p.schedAffinity(0, 33, 9) != -22 || p.schedAffinity(55, 32, 9) != -3 || copied {
		t.Fatal("invalid affinity query")
	}
	if n := p.schedAffinity(0, 128, 9); n != 32 || !copied || p.word(0) != 1<<63|2 || p.word(8) != 1 || p.word(16) != 0 || p.word(24) != 1<<63 {
		t.Fatal("sparse mask", n, loan)
	}
	copied = false
	ids[3] = 64
	if p.schedAffinity(0, 32, 9) != -5 || copied {
		t.Fatal("duplicate CPU")
	}
}

func TestRedirectedAffinity(t *testing.T) {
	var p page
	var loan [64]byte
	var pin runtime.Pinner
	pin.Pin(&loan)
	defer pin.Unpin()
	p[2], p[21] = uint64(uintptr(unsafe.Pointer(&loan[0]))), 1
	p[320], p[321], p[324], p[392], p[395] = 3, 2, 1, 2, 1<<63
	a, b := &tasks[1], &tasks[2]
	oldA, oldB := *a, *b
	defer func() { *a, *b, ringGate = oldA, oldB, nil }()
	*a = task{active: true, uid: 7, euid: 7}
	*b = task{active: true, uid: 7, euid: 8}
	var proposed cpuSet
	var redirects int
	var refused bool
	ids := [...]uint64{1, 64, 255}
	ringGate = func(h, op, arg, off, n, d uint64) uint64 {
		switch {
		case h == 8 && op == 17:
			if arg == 42 {
				return 2
			}
			return ^uint64(2)
		case h == 0 && op == 20 && arg == 12:
			if n == 1 {
				return ^uint64(21)
			}
			p[12], p[13] = 3, 256
			return ids[off]
		case h == 0 && op == 20 && arg == 15 && off == 2 && n|d == 0:
			redirects++
			if refused {
				return ^uint64(15)
			}
			return 0
		case h == 0 && op == 5 && off == 0:
			if arg != 1 || n > 32 {
				return ^uint64(13)
			}
			for i := uint64(0); i < n; i++ {
				p.put(i, byte(proposed[i/8]>>(8*(i%8))))
			}
			return 0
		case h == 0 && op == 4 && arg == 1 && off == 0 && n == 32:
			return 0
		default:
			t.Fatalf("unexpected call (%d, %d, %d, %d, %d, %d)", h, op, arg, off, n, d)
			return 0
		}
	}
	set := func(n uint64) int64 { return p.setAffinity(a, 42, n, 1) }
	proposed = cpuSet{1, 0, 0, 1 << 63}
	if set(1) != -22 || set(0) != -22 || p.setAffinity(a, 42, 32, 0) != -14 ||
		p.setAffinity(a, 43, 32, 1) != -3 || redirects != 0 {
		t.Fatal("bad input changed placement")
	}
	if set(128) != 0 || redirects != 1 || p.chooseCPU(&b.affinity) != 256 ||
		p.schedAffinity(42, 32, 1) != 32 || p.word(0) != 0 || p.word(24) != 1<<63 {
		t.Fatal("sparse affinity", b.affinity)
	}
	p[396] = p.chooseCPU(&b.affinity)
	if p.returnCPU() != 255 || p[455] != 1 {
		t.Fatal("rseq placement")
	}
	p[395] = 0
	if p.chooseCPU(&b.affinity) != 0 {
		t.Fatal("full destination selected")
	}
	proposed = cpuSet{2, 1, 0, 1 << 63}
	refused = true
	if set(1) != -16 || b.affinity[3] != 1<<63 {
		t.Fatal("failed redirect committed")
	}
	refused = false
	a.euid = 0
	if set(1) != -1 {
		t.Fatal("no CAP_SYS_NICE")
	}
	a.capBound = 1 << 23
	if set(1) != 0 || !b.affinity.allows(1) || b.affinity.allows(64) {
		t.Fatal("short mask")
	}
	p[321] = 0
	if set(32) != 0 || !b.affinity.empty() || redirects != 3 {
		t.Fatal("all CPUs")
	}
}

func TestCycleAffinity(t *testing.T) {
	var p page
	save := tasks[1]
	defer func() { tasks[1] = save }()
	tasks[1] = task{active: true, affinity: cpuSet{0, 0, 0, 1 << 63}}
	p[320], p[480] = 2, 256
	p.checkCycle()
	if p[481] != 2 {
		t.Fatal("can't evacuate pinned task")
	}
	tasks[1].affinity[0] = 1
	p.checkCycle()
	if p[481] != 1 {
		t.Fatal("two choices")
	}
	p.vetoPinned(&cpuSet{0, 0, 0, 1 << 63})
	if p[481] != 2 {
		t.Fatal("same-turn affinity change")
	}
	tasks[1].active = false
	p.checkCycle()
	if p[481] != 1 {
		t.Fatal("inactive slot")
	}
	p[480], p[481] = 0, 0
	p.checkCycle()
	if p[481] != 0 {
		t.Fatal("spurious proposal")
	}
}

// A full survivor queue must not switch Persona back to the uniprocessor
// path or issue an unbacked lease for the retiring CPU.
func TestRetirementWithoutCapacity(t *testing.T) {
	var p page
	old, gate, charged, start := tasks[1], ringGate, running, runningSince
	defer func() { tasks[1], ringGate, running, runningSince = old, gate, charged, start }()
	tasks[1] = task{active: true, started: true, peerReady: true}
	p[1], p[21], p[32], p[40], p[64] = 183, 1, 777, 124, 0x4000
	p[320], p[323], p[327], p[473], p[483] = 0, 19, 7, 3, 1
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h == 0 && op == 7 {
			return 100
		}
		t.Fatalf("unexpected selection %d %d", h, op)
		return 0
	}
	if p.timedEntry(2) != 2 || p[32] != 0 || p[64] != 0x4000 ||
		tasks[1].peerReady || p[322]|p[325]|p[326] != 0 || p[473] != 3 ||
		tasks[1].usage.thread.user != 18 || tasks[1].usage.thread.system != 7 {
		t.Fatal("lost syscall result or issued without room")
	}
	tasks[1].waitnr = 98
	tasks[1].blocked = true
	if p.timedEntry(3) != 2 || !tasks[1].blocked || tasks[1].waitnr != 98 || p[64] != 0x4000 {
		t.Fatal("retirement consumed a pending wait")
	}
}

func TestPackedAffinitySnapshot(t *testing.T) {
	old := ringGate
	defer func() { ringGate = old }()
	var p page
	var status int64
	calls := 0
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		calls++
		if h|b|d != 0 || op != 20 || a != 12 || c != 1 {
			t.Fatal("unexpected affinity fallback")
		}
		return uint64(status)
	}
	for _, tt := range []struct {
		bits         cpuSet
		n, limit     uint64
		status, want int64
	}{
		{cpuSet{1}, 1, 1, 0, 8},
		{cpuSet{1 << 63}, 1, 64, 0, 8},
		{cpuSet{^uint64(0), 1}, 65, 65, 0, 16},
		{cpuSet{1, 1, 0, 1 << 63}, 3, 256, 0, 32},
		{cpuSet{1}, 1, 256, 0, 32},
		{cpuSet{1, 1}, 2, 64, 0, -5},
		{cpuSet{1, 2}, 2, 65, 0, -5},
		{cpuSet{}, 0, 1, 0, -5},
		{cpuSet{1}, 2, 2, 0, -5},
		{cpuSet{1}, 1, 257, 0, -5},
		{cpuSet{1}, 1, 1, 1, -5},
		{cpuSet{1}, 1, 1, -13, -13},
	} {
		copy(p[8:12], tt.bits[:])
		p[12], p[13], status = tt.n, tt.limit, tt.status
		mask := cpuSet{7}
		calls = 0
		if got := p.onlineMask(&mask); got != tt.want || calls != 1 ||
			got > 0 && mask != tt.bits || got < 0 && mask != (cpuSet{7}) {
			t.Fatalf("mask %+v got %d %v calls=%d", tt, got, mask, calls)
		}
	}
}
