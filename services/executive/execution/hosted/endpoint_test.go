package hosted

import "testing"

func TestWorkerTransactions(t *testing.T) {
	var p Plan
	call := func(op uint64, expected Status, args ...uint64) [4]uint64 {
		t.Helper()
		w := [32]uint64{op, 11, 12, uint64(len(args)+2) * 8, 7, 3}
		copy(w[6:], args)
		before := p
		if got := p.Dispatch(&w); got != expected || got != OK && p != before {
			t.Fatalf("op %d got %d want %d", op, got, expected)
		}
		return [4]uint64(w[12:16])
	}
	call(1, OK, 2)
	for _, index := range []int{1, 2, 3, 4, 5, 10, 15} {
		w := [32]uint64{2, 11, 12, 40, 7, 3, 44, 1, 0}
		w[index]++
		if p.Dispatch(&w) == OK {
			t.Fatal("bad credential or shape", index)
		}
	}
	call(2, OK, 44, 1, 0)
	call(2, Stale, 44, 2, 1)
	d := call(3, OK, 44, 1, 0)
	call(4, Stale, 44, 1, d[0]+1, 33, 55, 6)
	call(4, OK, 44, 1, d[0], 33, 55, 6)
	call(5, OK, 44, 1, 33, 55, 17)
	if got := call(6, OK, 44, 1, 33, 55); got != [4]uint64{0, 6, 17, 2} {
		t.Fatal(got)
	}
	call(7, OK, 44, 1, 33, 55, 7)
	call(8, OK, 44, 1, 33, 55, 8)
	if got := call(6, OK, 44, 1, 33, 55); got != [4]uint64{0, 8, 17, 2} {
		t.Fatal(got)
	}
	call(9, OK, 44, 1, 33, 55)
	call(9, Stale, 44, 1, 33, 55)
	call(10, OK, 44, 1)
	call(11, OK, 44, 1, 0, 1)
	call(3, Denied, 44, 1, 0)
	call(13, OK)
	call(14, Busy)
	call(12, OK, 44, 1)
	call(14, OK)
	call(13, Denied)
}
