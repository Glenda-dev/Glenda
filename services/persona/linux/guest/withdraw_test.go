//go:build glendaguest

package guest

import "testing"

func TestWithdrawWait(t *testing.T) {
	saved, gate, mask, changed := registrations, ringGate, waiting, changedIO
	defer func() { registrations, ringGate, waiting, changedIO = saved, gate, mask, changed }()
	var p page
	p[21] = 64
	const bit = 1 << 63
	for _, rc := range []int64{0, 1, 2, -116, -5} {
		registrations[64], waiting, changedIO = 41, bit|1, bit|2
		calls := 0
		ringGate = func(h, op, a, b, c, d uint64) uint64 {
			calls++
			if h != 12 || op != 3 || a != 41 || b|c|d != 0 {
				t.Fatal("wrong ticket")
			}
			return uint64(rc)
		}
		got := p.withdrawWait()
		if rc == -5 {
			if got != rc || registrations[64] != 41 || waiting != bit|1 || changedIO != bit|2 {
				t.Fatal("lost live ticket")
			}
			continue
		}
		if (got == 0) != (rc == 0) || got < 0 || registrations[64] != 0 || waiting != 1 || changedIO != 2 ||
			p.withdrawWait() <= 0 || calls != 1 {
			t.Fatal("incorrect withdrawal", rc, got)
		}
	}
}
