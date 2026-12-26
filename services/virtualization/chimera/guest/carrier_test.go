package guest

import "testing"

func TestPinnedHardwareContinuation(t *testing.T) {
	saved := machine
	defer func() { machine = saved }()
	machine = vm{indirect: true, cpus: 2}
	p := [16]uint64{8, 0, 1, 42, 42, 1, 1}
	check := func(words [16]uint64, ok bool) {
		t.Helper()
		op := words[0]
		Dispatch(words[:])
		if ok && ((op == 8 && words[8] != words[6]) || (op == 9 && words[8] != 0)) {
			t.Fatal("invalid continuation receipt", words)
		}
		if (words[0] == 0) != ok {
			t.Fatal(words, ok)
		}
	}
	check(p, true)
	check(p, false)
	check([16]uint64{3}, false)
	p[0] = 9
	check(p, false)
	p[7] = 7
	check(p, false)
	p[8] = 1
	for _, i := range []int{1, 2, 3, 4, 5, 6, 8, 15} {
		q := p
		q[i]++
		check(q, false)
	}
	check(p, true)
	check(p, false)
	p[0], p[7], p[8] = 8, 0, 0
	check(p, false)
	p[6] = 2
	check(p, true)
}
