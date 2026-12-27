//go:build !glendaguest

package guest

import "testing"

func TestIdleSignalSource(t *testing.T) {
	var p page
	term := terminal{virtual: true}
	sample := func(want, quiet uint64) {
		t.Helper()
		p[8] = 99
		if got := term.operate(5, &p, loan{}, 0, 0); got != want || p[8] != quiet {
			t.Fatalf("signal=%d quiet=%d", got, p[8])
		}
	}
	sample(0, 1)
	term.local = isig
	sample(0, 0)
	term.local = 0
	term.pending = 3<<32 | 2
	sample(3<<32|2, 0)
	old := pairs[1].line.pending
	defer func() { pairs[1].line.pending = old }()
	pairs[1].line.pending = 4<<32 | 2
	sample(4<<32|2, 0)
	sample(0, 1)
}
