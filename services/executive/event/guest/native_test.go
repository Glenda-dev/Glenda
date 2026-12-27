package guest

import "testing"

func TestPrivateCompletion(t *testing.T) {
	ports = [len(ports)]privatePort{}
	p := [512]uint64{4: 1, 21: 1, 34: 1, 500: 0x31414e47}
	id := dispatch(80, &p)
	if id < 0x10000 {
		t.Fatal(id)
	}
	check := func(op, a, b, c uint64, want int64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = uint64(id), a, b, c
		if got := dispatch(op, &p); got != want {
			t.Fatalf("method %d got %d want %d", op, got, want)
		}
	}
	check(81, 7, 2, 3, 0)
	check(81, 7, 3, 4, -9)
	check(83, 0, 0, 0, -7)
	p[34] = 3
	check(82, 7, 1, 3, -10)
	check(82, 7, 2, 3, 0)
	check(83, 0, 0, 0, -2)
	p[34] = 1
	check(86, 7, 2, 0, -11)
	check(83, 0, 0, 0, 0)
	if p[8] == 0 || p[9] != 1 || p[10] != 7 || p[11] != 2 || p[13] != 2 || p[14] != 1 {
		t.Fatal(p[:16])
	}
	claim := p[8]
	check(83, 0, 0, 0, -10)
	check(84, claim+1, 0, 0, -10)
	check(84, claim, 0, 0, 0)
	check(85, 7, 2, 0, 4)
	check(81, 7, 3, 4, 0)
	check(86, 7, 3, 0, 0)
	check(86, 7, 3, 0, 0)
	check(83, 0, 0, 0, 0)
	if int32(p[13]>>32) != -13 || p[14] != 0 {
		t.Fatal(p[:16])
	}
	check(84, claim, 0, 0, 0)
	check(85, 7, 3, 0, 3)
	check(84, p[8], 0, 0, 0)
	check(87, 0, 0, 0, 0)
	check(81, 7, 4, 3, -6)
}

func TestPrivateCapacity(t *testing.T) {
	ports = [len(ports)]privatePort{}
	defer func() { ports = [len(ports)]privatePort{} }()
	p := [512]uint64{4: 1, 21: 1, 34: 1, 500: 0x31414e47}
	for i := range ports {
		id := dispatch(80, &p)
		if id != int64(0x10000+i) {
			t.Fatal(i, id)
		}
	}
	if got := dispatch(80, &p); got != -5 {
		t.Fatal(got)
	}
	p[4], p[5], p[6], p[7] = 0x10000, 123, 45, 9
	if got := dispatch(81, &p); got != 0 {
		t.Fatal(got)
	}
	p[21] = 2
	if got := dispatch(82, &p); got != -2 {
		t.Fatal("wrong owner published", got)
	}
	p[21] = 1
	if got := dispatch(85, &p); got != 2 {
		t.Fatal("pending reservation lost", got)
	}
}

func TestPortGenerations(t *testing.T) {
	ports = [len(ports)]privatePort{}
	defer func() { ports = [len(ports)]privatePort{} }()
	p := [512]uint64{4: 1, 21: 1, 34: 1, 500: 0x31414e47}
	stable := uint64(dispatch(80, &p))
	for i := uint64(1); i <= 320; i++ {
		p[4], p[34] = 1, 2+i*64
		id := uint64(dispatch(80, &p))
		if id != 0x10001+(i-1)*128 {
			t.Fatal(i, id)
		}
		if i > 1 {
			p[4] = id - 128
			if dispatch(87, &p) != -3 {
				t.Fatal("old generation authorized")
			}
		}
		p[4] = id
		if i%2 == 0 {
			if dispatch(87, &p) != 0 {
				t.Fatal("shutdown")
			}
		} else if dispatch(88, &p) != 0 {
			t.Fatal("owner departure")
		}
	}
	p[4], p[34] = stable, 1
	if dispatch(87, &p) != 0 {
		t.Fatal("unrelated live port invalidated")
	}
}

func TestPortOwnerLeaves(t *testing.T) {
	defer func() { ports = [len(ports)]privatePort{} }()
	for _, phase := range []string{"pending", "published", "claimed", "cancelled", "acked"} {
		t.Run(phase, func(t *testing.T) {
			ports = [len(ports)]privatePort{}
			p := [512]uint64{4: 1, 21: 7, 34: 2, 500: 0x31414e47}
			h := uint64(dispatch(80, &p))
			call := func(op, id, a, b, c uint64, want int64) {
				t.Helper()
				p[4], p[5], p[6], p[7] = id, a, b, c
				if got := dispatch(op, &p); got != want {
					t.Fatalf("op %d got %d want %d", op, got, want)
				}
			}
			call(81, h, 3, 7, 8, 0)
			p[34] = 8
			call(88, 0, 0, 0, 0, 0)
			p[34] = 2
			call(85, h, 3, 7, 0, 2)
			if phase == "cancelled" {
				call(86, h, 3, 7, 0, 0)
			} else if phase != "pending" {
				call(82, h, 3, 7, 8, 0)
				call(82, h, 3, 7, 8, 0)
			}
			if phase == "claimed" || phase == "acked" {
				call(83, h, 0, 0, 0, 0)
			}
			claim := p[8]
			if phase == "acked" {
				call(84, h, claim, 0, 0, 0)
			}
			call(88, 0, 0, 0, 0, 0)
			call(88, 0, 0, 0, 0, 0)
			call(82, h, 3, 7, 8, -6)
			call(83, h, 0, 0, 0, -6)
			p[4] = 1
			next := uint64(dispatch(80, &p))
			if next != h+uint64(len(ports)) {
				t.Fatal("generation did not advance")
			}
			call(82, h, 3, 7, 8, -3)
			call(84, h, claim, 0, 0, -3)
			call(81, next, 5, 9, 10, 0)
			call(85, next, 5, 9, 0, 2)
		})
	}
}
