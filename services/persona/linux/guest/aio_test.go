//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

// Exercise the persona's wait/retry path independently from descriptor I/O.
// The simulated wait provider has no fd interests, as for io_getevents.
var aioHost struct {
	p          page
	loan, user [4096]byte
	now        uint64
}

//go:linkname aioGate glenda_gate
func aioGate(_, h, op, a, b, c, d uint64) uint64 {
	if ringGate != nil {
		return ringGate(h, op, a, b, c, d)
	}
	s := &aioHost
	if h == 0 {
		switch op {
		case 7:
			return s.now
		case 4:
			copy(s.user[a:a+c], s.loan[b:b+c])
			return 0
		case 5:
			copy(s.loan[b:b+c], s.user[a:a+c])
			return 0
		}
	}
	if h == 12 {
		switch op {
		case 1:
			s.p[8] = a
			return 123
		case 2, 3:
			if a == 123 {
				return 0
			}
		case 4:
			s.p[8], s.p[9], s.p[10] = 0, 0, s.now
			return 0
		}
	}
	panic("unexpected gate")
}

func TestAIOWaitAndOwner(t *testing.T) {
	s := &aioHost
	var pin runtime.Pinner
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	p := &s.p
	p[2], p[21] = uint64(uintptr(unsafe.Pointer(&s.loan[0]))), 2
	s.now = 10
	w := &tasks[2]
	w.leader = 1
	defer func() {
		p.cancelWait()
		*w = task{}
		p.dropAIO(1, aioExit)
	}()
	ctx := &aioContexts[0]
	*ctx = aioContext{owner: 1, id: 17, capacity: 1, count: 1}
	ctx.events[0] = aioEvent{11, 22, 33}
	binary.LittleEndian.PutUint64(s.user[72:], 90)
	get := func(want int64) {
		t.Helper()
		w.blocked = false
		if got := p.aio(w, 4, 17, 2, 2, 128, 64); got != want {
			t.Fatalf("io_getevents returned %d, want %d", got, want)
		}
		if w.blocked {
			w.waitnr = 4
		}
	}
	get(-11)
	if !w.blocked || w.deadline != 100 || w.aioDone != 1 || w.aioWait != 17 || ctx.count != 0 {
		t.Fatal("partial completion lost on park")
	}
	if mask, _ := p.filterWaits(2, 0, 0); mask != 0 {
		t.Fatal("empty queue spun")
	}
	ctx.events[0] = aioEvent{44, 55, -14}
	ctx.count = 1
	if mask, _ := p.filterWaits(2, 0, 0); mask != 2 {
		t.Fatal("missing completion wakeup")
	}
	p.cancelWait()
	get(2)
	for i, want := range []uint64{11, 22, 33, 0, 44, 55, ^uint64(13), 0} {
		if got := binary.LittleEndian.Uint64(s.user[128+i*8:]); got != want {
			t.Fatal("resumed event", i, got, want)
		}
	}
	w.deadline = 0
	ctx.count = 1
	get(-11)
	s.now = 100
	p.cancelWait()
	get(1)
	w.deadline = 0
	get(-11)
	p.dropAIO(1, aioExit)
	if mask, _ := p.filterWaits(2, 0, 0); mask != 2 {
		t.Fatal("destroyed context did not wake waiter")
	}
	p.cancelWait()
	get(-22)
}
