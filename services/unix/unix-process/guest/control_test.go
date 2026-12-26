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
