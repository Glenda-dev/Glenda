//go:build !glendaguest

package guestjournal_test

import (
	storage "glenda/services/storage/storage/guest"
	"testing"
)

// The backend may have persisted the flush while its completion is delayed.
// Even then an unconfirmed barrier cannot authorize another transaction.
func TestUnconfirmedFlush(t *testing.T) {
	d := newDriver(t, makeBase(t))
	d.change(make([]byte, block))
	timedOut := false
	storage.HostGate = func(g, h, op, a, n, c, e uint64) uint64 {
		if timedOut {
			t.Fatal("issued I/O after timeout")
		}
		rc := d.gate(g, h, op, a, n, c, e)
		if op == 6 && rc == 0 {
			timedOut = true
			return ^uint64(109)
		}
		return rc
	}
	if got := d.run(4); got != -110 || !timedOut {
		t.Fatalf("checkpoint got %d", got)
	}
	for _, op := range []uint64{4, 3, 2} {
		if got := d.run(op); got != -5 {
			t.Fatalf("frozen op %d returned %d", op, got)
		}
	}
}
