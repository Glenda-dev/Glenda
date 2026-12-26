package view

import "testing"

func TestIndependentReadOnlyBranch(t *testing.T) {
	var p Provider
	for _, c := range []struct {
		w    [32]uint64
		want uint64
	}{
		{[32]uint64{0, 5, 7, 1, 2, 1, 0, 6}, 0},
		{[32]uint64{4, 8, 7, 9, 10}, Denied},
		{[32]uint64{4, 5, 7, 9, 10}, 0},
		{[32]uint64{4, 9, 10, 11, 12}, Denied},
		{[32]uint64{1, 9, 10}, 0},
		{[32]uint64{2, 9, 10, 1}, 0},
		{[32]uint64{0, 9, 10, 2, 2, 1, 0, 4}, Denied},
		{[32]uint64{0, 5, 7, 2, 2, 1, 0, 4}, 0},
		{[32]uint64{2, 9, 10, 1}, Stale},
		{[32]uint64{3, 9, 10}, 0},
		{[32]uint64{1, 9, 10}, Closed},
		{[32]uint64{1, 5, 7}, 0},
		{[32]uint64{4, 5, 7, 9, 11}, Denied},
	} {
		if rc := p.Dispatch(&c.w); rc != c.want {
			t.Fatalf("%v got %d", c.w, rc)
		}
	}
}
