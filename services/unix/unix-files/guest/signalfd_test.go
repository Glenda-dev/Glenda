//go:build !glendaguest

package guest

import "testing"

func TestSignalFD(t *testing.T) {
	b, invoke := eventCalls(t)
	invoke(-9, 59, 5, 0, 0, 0)
	invoke(-22, 59, 0, 0, 0, 0)
	invoke(-22, 59, ^uint64(0), 0, 2, 0)
	invoke(3, 59, ^uint64(0), 1<<9, closeExec|nonblock, 0)
	invoke(1, 11, 3, 1, 0, 0)
	invoke(4, 10, 3, 0, 0, 0)
	invoke(4, 59, 4, 1<<11|1<<8|1<<18, 0, 0)
	invoke(-22, 3, 3, 127, 0, 0)
	invoke(-22, 4, 3, 128, 0, 0)
	invoke(-29, 18, 3, 128, 0, 0)
	prev := HostGate
	defer func() { HostGate = prev }()
	pending := true
	HostGate = func(gate, handle, op, waiter, mask, consume, d uint64) uint64 {
		if handle != 8 || op != 21 || mask != 1<<11 || (consume == 1 && waiter != 0) || (consume == 0 && waiter != 60) {
			t.Fatalf("bad signal gate %d %d %d %d %d", handle, op, waiter, mask, consume)
		}
		if !pending {
			return 0
		}
		if consume == 0 {
			return 1
		}
		pending = false
		return 12
	}
	invoke(5, 35, 0, 0, 0, 0)
	b.store64(0, 1|edge)
	invoke(0, 36, 5, 1, 3, 0)
	invoke(1, 37, 5, 1, 0, 0)
	invoke(0, 37, 5, 1, 0, 0)
	invoke(1, 21, 3, 5, 0, 0)
	invoke(128, 3, 3, 256, 0, 0)
	if b.load64(0) != 12 {
		t.Fatal("missing signal")
	}
	invoke(0, 21, 4, 1, 0, 0)
	invoke(-11, 3, 4, 128, 0, 0)
}
