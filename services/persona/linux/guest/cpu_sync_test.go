//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestPrivateExpedited(t *testing.T) {
	var p page
	p[320] = 1 // all other processors may already be leased
	saved := tasks[63]
	tasks[63] = task{}
	sibling := task{leader: 63}
	var other task
	var calls uint64
	fail := true
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h != 0 || op != 20 || a != 14 || b|c|d != 0 {
			t.Fatal("wrong synchronization gate")
		}
		calls++
		if fail {
			return ^uint64(4)
		}
		return 0
	}
	defer func() { ringGate = nil; tasks[63] = saved }()
	check := func(w *task, cmd, flags uint64, want int64, n uint64) {
		t.Helper()
		got := p.syscall(w, 283, cmd, flags, 0, 0, 0, 0)
		if got != want || calls != n {
			t.Fatalf("cmd %d flags %d returned %d after %d gates", cmd, flags, got, calls)
		}
	}
	check(&sibling, 0, 0, 24, 0)
	check(&sibling, 8, 0, -1, 0)
	check(&sibling, 16, 1, -22, 0)
	check(&sibling, 4, 0, -22, 0)
	check(&sibling, 16, 0, -5, 1)
	check(&tasks[63], 8, 0, -1, 1)
	fail = false
	check(&sibling, 16, 0, 0, 2)
	check(&tasks[63], 16, 0, 0, 2)
	check(&tasks[63], 8, 0, 0, 3)
	check(&other, 8, 0, -1, 3)
	fail = true
	check(&sibling, 8, 0, -5, 4)
	p[320] = 0
	check(&other, 16, 0, 0, 4)
	check(&other, 8, 0, 0, 4)
}

func TestRseqReturnCPU(t *testing.T) {
	s := &aioHost
	saved := *s
	defer func() { *s = saved }()
	var pin runtime.Pinner
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	p := &s.p
	*p = page{}
	p[2] = uint64(uintptr(unsafe.Pointer(&s.loan[0])))
	p[320], p[324] = 1, 7
	const addr = 32
	var w task
	get := func(off int) uint32 { return binary.LittleEndian.Uint32(s.user[off:]) }
	if p.rseqCall(&w, addr, 32, 0, 123) != 0 || p[455] != 1 || get(addr) != 7 || get(addr+4) != 7 {
		t.Fatal("register")
	}
	for _, cpu := range []uint64{3, 0, 1, 6} {
		p[324], p[455] = cpu, 0
		if !p.rseqResume(&w) || p[455] != 1 {
			t.Fatal("resume affinity")
		}
		p[455] = 0
		if p.getCPU(128, 132) != 0 || p[455] != 1 || get(128) != uint32(cpu) || get(132) != 0 || get(addr) != get(128) || get(addr+4) != get(128) || get(addr+20) != 0 || get(addr+24) != get(128) {
			t.Fatal("inconsistent identity", cpu)
		}
	}
	p[320], p[455] = 0, 0
	if !p.rseqResume(&w) || p.getCPU(128, 132) != 0 || p[455] != 0 || get(addr)|get(addr+4)|get(addr+24)|get(128) != 0 {
		t.Fatal("embedded CPU")
	}
}
