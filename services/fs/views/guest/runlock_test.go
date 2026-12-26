//go:build !glendaguest

package guest

import (
	"bytes"
	"runtime"
	"testing"
	"unsafe"
)

func TestLockMountAndRootBind(t *testing.T) {
	var pin runtime.Pinner
	defer pin.Unpin()
	p, b := new(page), new(buffer)
	pin.Pin(p)
	pin.Pin(b)
	p[0], p[2], p[3], p[21] = 1, uint64(uintptr(unsafe.Pointer(b))), 8192, 1
	gate := HostGate
	defer func() { HostGate = gate }()
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h != 8 || op != 18 || a != 1 {
			t.Fatal("unexpected process request")
		}
		clear(p[7:19])
		p[8] = 71
		return 1
	}
	read := func(mask uint64) uint64 {
		p[4], p[5], p[6], p[7] = procTaskInfo|1<<16, 0, 8192, 6
		p[17], p[18] = mask, 71
		copy(b[4096:], "/alias")
		return Entry(viewsMounts, uint64(uintptr(unsafe.Pointer(p))))
	}
	const run = uint64(16) << 25
	const lock = uint64(17) << 40
	for _, mask := range []uint64{lock, run | 1<<40, run | lock | 1<<45} {
		if read(mask) != invalid {
			t.Fatalf("accepted invalid mount mask %#x", mask)
		}
	}
	n := read(16 | run | lock)
	if n > 8192 || !bytes.Contains(b[:n], []byte("10 6 0:10 / /run/lock ro - tmpfs tmpfs ro\n")) || !bytes.Contains(b[:n], []byte("9 1 0:1 / /alias rw - ext4 /dev/vda rw\n")) {
		t.Fatal("child mount or root bind changed identity")
	}
}
