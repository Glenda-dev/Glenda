//go:build glendaguest

package guest

import "testing"

func TestLockEdits(t *testing.T) {
	var s lockState
	var model [64]bool
	// Vary the boundaries and direction. Compare against a page-per-bit
	// model after every operation, including failed preflights.
	x := uint32(0xedd745)
	for i := 0; i < 12000; i++ {
		x = x*1664525 + 1013904223
		start := int(x >> 26)
		end := start + 1 + int(x>>12&63)%(64-start)
		on := x&128 != 0
		budget := uint64(x >> 1 & 63)
		before := s
		next := model
		for j := start; j < end; j++ {
			next[j] = on
		}
		want := uint64(0)
		for _, locked := range next {
			if locked {
				want++
			}
		}
		err := s.edit(uint64(start)<<12, uint64(end)<<12, on, false, budget)
		if s != before || err != s.edit(uint64(start)<<12, uint64(end)<<12, on, true, budget) {
			t.Fatal("preflight", i)
		}
		if on && want > budget {
			if err != -12 || s != before {
				t.Fatal("failed charge", i)
			}
			continue
		}
		if err != 0 || s.pages != want {
			t.Fatal(i, s.pages, want, err)
		}
		model = next
		for j, locked := range model {
			if s.overlaps(uint64(j)<<12, uint64(j+1)<<12) != locked {
				t.Fatal("overlap", i, j)
			}
		}
		for j := 0; j < s.count; j++ {
			r := s.spans[j]
			if r.start >= r.end || j > 0 && s.spans[j-1].end >= r.start {
				t.Fatal("noncanonical", i)
			}
		}
	}
}

func TestLockCapacity(t *testing.T) {
	var s lockState
	for i := uint64(0); i < uint64(len(s.spans)); i++ {
		if s.edit(i<<14, (i<<14)+12288, true, true, ^uint64(0)) != 0 {
			t.Fatal(i)
		}
	}
	before := s
	if s.edit(4096, 8192, false, true, 0) != -12 || s != before {
		t.Fatal("lost pages on failed split")
	}
	if s.edit(0, 1<<24, true, true, ^uint64(0)) != 0 || s.count != 1 || s.pages != 4096 {
		t.Fatal("join")
	}
}
