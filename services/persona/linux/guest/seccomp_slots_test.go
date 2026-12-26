//go:build glendaguest

package guest

import "testing"

func TestFilterPoolUsesAllProgramIDs(t *testing.T) {
	if len(filters) != 32 {
		t.Fatal("filter capacity changed")
	}
	saved := tasks[1]
	defer func() {
		tasks[1] = saved
		for i := range filters {
			filters[i].previous = 0
		}
	}()
	tasks[1].active = true
	tasks[1].filter = 0
	for i := uint32(1); i <= 32; i++ {
		if got := freeFilter(); got != i {
			t.Fatalf("new ID %d, want %d", got, i)
		}
		filterAt(i).previous = tasks[1].filter
		tasks[1].filter = i
	}
	if freeFilter() != 0 {
		t.Fatal("allocated past full pool")
	}
	filterAt(18).previous = 16
	if freeFilter() != 17 {
		t.Fatal("wrong reclaimed slot")
	}
}
