package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestControlSignalImage(t *testing.T) {
	oldActions, oldSignals := actions, signalThreads
	defer func() { actions, signalThreads = oldActions, oldSignals }()
	var s namespace
	for i := 2; i <= 3; i++ {
		s.procs[i] = process{pid: uint64(i), ppid: uint64(i - 1), state: live}
	}
	actions = [65][65]signalAction{}
	actions[2][17] = signalAction{handler: 0x41100, mask: 0x44}
	for i := 2; i <= 5; i++ {
		signalThreads[i] = signalThread{owner: uint64(min(i, 3)), mask: uint64(i)}
	}
	img := [2048]uint64{0x231434e47, 4}
	var pin runtime.Pinner
	pin.Pin(&img)
	defer pin.Unpin()
	p := [512]uint64{2: uint64(uintptr(unsafe.Pointer(&img))), 3: 16384, 4: 4, 5: 1, 500: 0x31414e47}
	signalThreads[4].pending = 32
	if s.dispatch(191, &p) != -16 {
		t.Fatal("pending signal lost")
	}
	signalThreads[4].pending = 0
	if s.dispatch(191, &p) != 0 {
		t.Fatal("export")
	}
	actions[2][17] = signalAction{}
	signalThreads[4].mask = 1
	p[5] = 2
	if s.dispatch(191, &p) != 0 || actions[2][17].handler != 0x41100 || signalThreads[4].mask != 4 {
		t.Fatal("import")
	}
	p[4], img[1] = 5, 5
	signalThreads[4].mask = 64
	if s.dispatch(191, &p) != 0 || signalThreads[4].mask != 64 {
		t.Fatal("live target overwritten")
	}
	img[543] = unmaskable
	if s.dispatch(191, &p) == 0 {
		t.Fatal("unmaskable signal blocked")
	}
}

func TestSignalSuspendCuts(t *testing.T) {
	oldActions, oldSignals, oldSerial := actions, signalThreads, nextDelivery
	defer func() { actions, signalThreads, nextDelivery = oldActions, oldSignals, oldSerial }()
	var s namespace
	actions, signalThreads, nextDelivery = [65][65]signalAction{}, [65]signalThread{}, 0
	for i := 2; i <= 3; i++ {
		s.procs[i] = process{pid: uint64(i), ppid: uint64(i - 1), state: live}
	}
	for i := 2; i <= 5; i++ {
		signalThreads[i].owner = uint64(min(i, 3))
	}
	const sig, bit = 10, 1 << (10 - 1)
	actions[2][sig] = signalAction{handler: 0x41000}
	signalThreads[2].mask = bit
	img := [2048]uint64{0x231434e47, 5}
	var pin runtime.Pinner
	pin.Pin(&img)
	defer pin.Unpin()
	export := [512]uint64{2: uint64(uintptr(unsafe.Pointer(&img))), 3: 16384, 4: 5, 5: 1, 500: 0x31414e47}
	check := func(want int64) {
		t.Helper()
		if rc := s.dispatch(191, &export); rc != want {
			t.Fatalf("handover got %d want %d, thread %+v", rc, want, signalThreads[2])
		}
	}
	p := [512]uint64{21: 2, 34: 2, 500: 0x31414e47}
	run := func(op uint64, want int64, a, b, c, d uint64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = a, b, c, d
		if rc := s.dispatch(op, &p); rc != want {
			t.Fatalf("method %d got %d want %d", op, rc, want)
		}
	}
	check(0)
	// Arrival before mask exchange, after exchange, and while handling.
	run(85, 0, 2, 2, sig, 2)
	run(87, 0, 0, 0, 0, 0)
	for i := uint64(1); i <= 3; i++ {
		if i != 2 {
			check(-16)
		}
		run(86, 0, 0, 0, 0, 0)
		check(-16)
		if i == 2 {
			run(87, 0, 0, 0, 0, 0)
			run(85, 0, 2, 2, sig, 2)
		}
		run(87, 1, 0, 0, 0, 0)
		check(-16)
		run(88, 0, 0, 0, 0, 0)
		if p[8] != i || uint32(p[9]) != sig {
			t.Fatal("delivery", p[8:12])
		}
		check(-16)
		if i == 2 {
			run(85, 0, 2, 2, sig, 2)
		}
		run(88, -11, 0, 0, 0, 0)
		run(89, -116, i-1, 0, 0, 0)
		check(-16)
		run(89, 0, i, 0, 0, 0)
		run(89, -116, i, 0, 0, 0)
		run(84, 0, 0, 0, 0, 0)
		if p[8] != bit {
			t.Fatal("restore", p[8])
		}
		if i != 2 {
			check(0)
		}
	}
}
