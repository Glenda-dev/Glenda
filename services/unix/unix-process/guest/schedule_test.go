package guest

import "testing"

// Independent oracle for the original op 13 list. Exercise a cold or
// invalidated query, then a hit, with poisoned input and unused words.
func checkList(t *testing.T, s *namespace) {
	t.Helper()
	p := [512]uint64{21: 1, 8: ^uint64(0), 9: 42, 10: 9, 11: 32, 12: 13, 13: 37}
	want := p
	want[8], want[9], want[12], want[13] = 0, 0, s.childEpoch, 0
	for i := 1; i < len(s.procs); i++ {
		if s.procs[i].state != live {
			continue
		}
		bit := uint64(1) << (i - 1)
		want[8] |= bit
		if s.procs[i].pending != 0 {
			want[9] |= bit
		}
		if s.procs[i].nice != 0 {
			want[13] |= bit
		}
	}
	for pass := 0; pass < 2; pass++ {
		got := p
		if rc := s.dispatch(13, &got); rc != 0 || got != want {
			t.Fatalf("list pass=%d rc=%d words=%x want=%x", pass, rc, got[8:14], want[8:14])
		}
	}
}

func TestScheduleMasks(t *testing.T) {
	var s namespace
	var p [512]uint64
	call := func(slot, op, a, b, c, d uint64, want int64) {
		t.Helper()
		p[21], p[4], p[5], p[6], p[7] = slot, a, b, c, d
		if got := s.dispatch(op, &p); got != want {
			t.Fatalf("slot=%d op=%d got=%d want=%d", slot, op, got, want)
		}
		checkList(t, &s)
	}
	call(1, 1, 0, 0, 0, 0, 1)
	call(1, 24, 1, 0, 0, 5, 0)
	call(1, 2, 17, 0, 0, 0, 2) // inherited nice
	call(1, 2, 0, 0, 1, 0, 3)
	call(3, 4, 0, 0, 0, 0, -22)
	call(1, 19, 3, 0, 0, 0, 0)
	call(1, 2, 0, 0, 0, 0, 4)
	call(1, 3, 3, 0, 0, 0, 0)
	call(1, 24, 2, 1, 0, 0, 0)
	call(1, 11, 2, 64, 0, 0, 0)
	call(2, 13, 2, 0, 0, 0, 0)
	if p[10] != 1<<63 {
		t.Fatal("pending detail")
	}
	call(2, 12, 0, 1, 0, 0, 64) // peek
	call(2, 12, 1<<63, 0, 0, 0, 0)
	call(2, 12, 0, 0, 0, 0, 64)
	call(1, 20, 2, 0, 0, 0, 0)
	call(2, 21, 0, 1<<28, 1, 0, 29)
	call(2, 14, 19, 0, 0, 0, 0)
	call(1, 11, 2, 10, 0, 0, 0)
	call(1, 11, 2, 18, 0, 0, 0) // resume also posts SIGCHLD
	call(2, 14, 20, 0, 0, 0, 0)
	call(1, 11, 2, 9, 0, 0, 0)
	call(2, 4, 42<<8, 0, 0, 0, 0)
	call(1, 13, 1, 1, 2, 0, 2) // child probe must not consume
	call(1, 5, 2, 0, 1, 0, 2)
	for i := 2; i <= 64; i++ {
		call(1, 2, 17, 0, 0, 0, int64(i+3))
	}
	call(1, 2, 17, 0, 0, 0, -11)
	call(1, 11, 67, 64, 0, 0, 0)
	call(64, 24, 1, 0, 0, 1, 0)
	call(64, 13, 0, 2, 1<<63, 0, 64)
	call(64, 16, 123, 123, 123, 123, 0)
	call(1, 16, 456, 456, 456, 456, 0)
	call(1, 24, 1, 1, 0, 9, -1) // partial group update before failure
	if s.procs[1].nice != 9 {
		t.Fatal("missing partial change")
	}
}

func TestScheduleSharedNamespace(t *testing.T) {
	oldThreads, oldActions, oldDelivery := signalThreads, actions, nextDelivery
	defer func() { signalThreads, actions, nextDelivery = oldThreads, oldActions, oldDelivery }()
	signalThreads = [65]signalThread{}
	actions = [65][65]signalAction{}
	nextDelivery = 0
	var s namespace
	p := [512]uint64{21: 1, 34: 1, 500: 0x31414e47}
	call := func(op, a, b, c uint64, want int64) {
		t.Helper()
		p[4], p[5], p[6] = a, b, c
		if got := s.dispatch(op, &p); got != want {
			t.Fatalf("op=%d got=%d want=%d", op, got, want)
		}
		checkList(t, &s)
	}
	call(80, 0, 0, 0, 0)
	call(81, 2, 2, 0, 0)
	call(85, 1, 0, 10, 0)
	p[8] = 1
	call(83, 10, 1, 0, 0)
	call(85, 1, 0, 12, 0)
	call(87, 0, 0, 0, 1)
	var image [2048]uint64
	image[547] = 1 << 9
	if s.signalImage(&image, 5, 2) != 0 {
		t.Fatal("restore")
	}
	checkList(t, &s)
}

// Copy this test file unchanged to the pre-cache guest for a paired
// measurement. Each iteration includes the same op 13 provider dispatch.
// The signal cases alternate actual post and dequeue operations.
func BenchmarkScheduleMasks(b *testing.B) {
	for _, tc := range []struct {
		name      string
		n, period int
	}{
		{"steady8", 8, 0}, {"steady64", 64, 0}, {"signal16", 8, 16}, {"signal1", 8, 1},
	} {
		b.Run(tc.name, func(b *testing.B) {
			var s namespace
			for i := 1; i <= tc.n; i++ {
				s.procs[i] = process{pid: uint64(i), state: live}
			}
			p := [512]uint64{21: 1}
			q := [512]uint64{21: 2}
			var pending uint64
			i := 0
			b.ReportAllocs()
			for b.Loop() {
				if tc.period != 0 && i%tc.period == 0 {
					if pending == 0 {
						s.post(&s.procs[2], 10, 1)
					} else if s.dispatch(12, &q) != 10 {
						b.Fatal("dequeue")
					}
					pending ^= 2
				}
				if s.dispatch(13, &p) != 0 || p[9] != pending || p[8] != uint64(1)<<tc.n-1 {
					b.Fatal("wrong list")
				}
				i++
			}
		})
	}
}
