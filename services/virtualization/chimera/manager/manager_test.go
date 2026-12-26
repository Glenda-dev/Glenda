package manager

import "testing"

func approval(mode, backend uint64) [32]uint64 {
	w := [32]uint64{Install, 1, report, 7, 3, 9: mode, backend, 183, 1, 512 << 20, 1234, 0, 42, 24: 7, 7, 1, 1}
	if backend == 1 {
		w[12], w[15], w[20] = 2, 128, 55
	}
	return w
}

func TestPlacementAndAuthority(t *testing.T) {
	for _, mode := range []uint64{1, 2} {
		for _, backend := range []uint64{1, 2, 3} {
			w := approval(mode, backend)
			var m Manager
			check := func(q [32]uint64, want uint64) {
				t.Helper()
				saved := m
				if rc := m.Dispatch(&q); rc != want || rc != 0 && m != saved {
					t.Fatalf("%v got %v want %v", q, rc, want)
				}
			}
			check(w, Denied)
			if rc := m.Dispatch(&[32]uint64{Snapshot, 1, report, 0, 0, 1, 7, 1, 1, 1}); rc != 0 {
				t.Fatal(rc)
			}
			check(w, 0)
			check(w, Conflict)
			w[0], w[2] = Prepare, launch
			for _, idx := range []int{1, 2, 3, 4, 9, 10, 11, 12, 13, 14, 15, 16, 19, 20, 23, 24, 25, 26, 27} {
				stale := w
				stale[idx]++
				rc := uint64(Stale)
				if idx == 1 || idx == 2 || idx == 25 {
					rc = Denied
				}
				check(stale, rc)
			}
			check(w, 0)
			w[0], w[2], w[5], w[6] = Start, audit, 1, 1
			check(w, Denied)
			w[2] = 16
			check(w, Denied)
			w[2] = operator
			check(w, 0)
			start := w
			check(start, 0)
			w[0], w[2], w[5], w[6] = Observed, report, 2, 0
			check(w, Busy)
			w[7] = backend
			check(w, 0)
			w[0], w[2], w[5], w[6], w[7] = Stop, operator, 3, 2, 0
			w[25] = 0 // withdrawal must not prevent stop or recovery
			check(w, 0)
			stop := w
			w[0], w[2], w[5], w[6], w[7], w[8] = Drain, report, 4, 0, 1, 8
			check(w, 0)
			if m.state != Isolated {
				t.Fatal("premature clean")
			}
			w[5], w[8] = 5, 0
			check(w, 0)
			check(stop, 0)
			check(start, 0)
			if m.state != Stopped || m.seq != 6 {
				t.Fatal("replay reopened instance")
			}
			start[6] = 3
			check(start, Closed)
		}
	}
}
