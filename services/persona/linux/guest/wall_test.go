//go:build glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestPermitWallClocks(t *testing.T) {
	old, trace, gate := tasks[64], traceAll, ringGate
	defer func() { tasks[64], traceAll, ringGate = old, trace, gate }()
	tasks[64] = task{active: true, started: true}
	traceAll = false
	var buf [16]byte
	var pin runtime.Pinner
	pin.Pin(&buf)
	defer pin.Unpin()
	for _, isa := range []uint64{62, 183, 243, 258} {
		var p page
		p[1], p[2] = isa, uint64(uintptr(unsafe.Pointer(&buf)))
		p.authorizeLocal(64)
		op := uint64(113)
		if isa == 62 {
			op = 228
		}
		if p[325] != 1<<63 || p[461] != op || p[465]&p[495] != 0 || p[495] != 1<<0|1<<5 {
			t.Fatal("wrong wall grant", isa)
		}
		for id := uint64(0); id <= 64; id++ {
			var sampled uint64
			ringGate = func(h, op, a, b, c, d uint64) uint64 {
				if h == 0 && (op == 7 || op == 12) {
					sampled = op
					return 1700000000999999999
				}
				if h == 0 && op == 4 && a == 123 && b == 0 && c == 16 {
					return 0
				}
				t.Fatal("wrong provider", h, op)
				return 0
			}
			rc := p.clock(id, 123, false)
			bit := uint64(1) << id
			if p[495]&bit != 0 {
				if rc != 0 || sampled != 12 || p.word(0) != 1700000000 || p.word(8) != 999999999 {
					t.Fatal("different UTC route", id)
				}
			} else if p[465]&bit != 0 {
				if rc != 0 || sampled != 7 {
					t.Fatal("different monotonic route", id)
				}
			} else if rc != -22 || sampled != 0 {
				t.Fatal("unmapped clock", id)
			}
		}
	}
}
