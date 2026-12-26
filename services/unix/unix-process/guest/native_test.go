package guest

import "testing"

func TestNativeSignalsAndChildWait(t *testing.T) {
	var s namespace
	var p [512]uint64
	signalThreads = [65]signalThread{}
	actions = [65][65]signalAction{}
	defer func() { signalThreads = [65]signalThread{}; actions = [65][65]signalAction{} }()
	p[21], p[34], p[500] = 1, 1, 0x31414e47
	p[26], p[27], p[28], p[29] = 1000, 1000, 1000, 1000
	run := func(op, a, b, c, d uint64, want int64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = a, b, c, d
		if rc := s.dispatch(op, &p); rc != want {
			t.Fatalf("op %d got %d want %d", op, rc, want)
		}
	}
	run(80, 0, 0, 0, 0, 0)
	p[8], p[9], p[10], p[11] = 0x410000, 4, 0, 0
	run(83, 17, 1, 0, 0, 0)
	run(84, 2, 1, 1<<16|unmaskable, 0, 0)
	run(81, 2, 3, 0, 0, 0)
	p[21], p[34] = 2, 3
	run(84, 0, 0, 0, 0, 0)
	if p[8] != 1<<16 {
		t.Fatal("inherited mask", p[8])
	}
	run(4, 37<<8, 0, 0, 0, 0)
	p[21], p[34] = 1, 1
	run(87, 0, 0, 0, 0, 0)
	run(86, 0, 0, 0, 0, 0)
	run(87, 0, 0, 0, 0, 1)
	if p[8] != 17 || p[9] != 0x410000 || p[11] != 2 {
		t.Fatal("selected signal", p[8:12])
	}
	run(88, 0, 0, 0, 0, 0)
	if p[8] == 0 || p[9] != 1<<32|17 || p[10] != 1000<<32|2 || p[11] != 37 {
		t.Fatal("receipt", p[8:12])
	}
	serial := p[8]
	run(88, 0, 0, 0, 0, -11)
	run(89, serial+1, 0, 0, 0, -116)
	run(89, serial, 0, 0, 0, 0)
	run(89, serial, 0, 0, 0, -116)
	run(84, 0, 0, 0, 0, 0)
	if p[8] != 1<<16 {
		t.Fatal("restored mask", p[8])
	}
	run(5, 2, 0, 0, 0, 2)
	if p[9] != 37<<8 {
		t.Fatal("child exit", p[9])
	}
	run(5, 2, 0, 1, 0, 2)
	run(5, 2, 0, 1, 0, -10)
}
