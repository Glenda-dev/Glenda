package guest

import "testing"

func TestSubscription(t *testing.T) {
	waits[1] = wait{}
	var p [512]uint64
	p[4] = 1
	test := func(op, gen, a, b uint64, want int64) {
		t.Helper()
		p[5], p[6], p[7] = gen, a, b
		if got := dispatch(op, &p); got != want {
			t.Fatalf("op %d: got %d, want %d", op, got, want)
		}
	}
	test(1, 1, 0, 0, 0)
	test(1, 2, 0, 0, -16)
	test(2, 1, 10, 3<<32|1, 0)
	test(2, 1, 10, 4<<32|4, 0)
	test(3, 1, 0, 0, 0)
	if p[8] != 10 || p[9] != 3<<32|5 || p[10] != 1 {
		t.Fatal(p[8:11])
	}
	test(4, 1, 9, 0, -116)
	test(4, 1, 10, 0, 1)
	test(4, 1, 0, 0, 1)
	test(5, 1, 0, 0, 1)
	test(1, 1, 0, 0, -116)
	test(1, 2, 0, 0, 0)
	test(5, 1, 0, 0, -116)
	test(4, 2, 0, 0, 2)
	test(4, 2, 10, 0, 2)
	test(5, 2, 0, 0, 2)
}
