//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestNativeRootSharesOrdinaryDescriptions(t *testing.T) {
	var pg page
	var data buffer
	var disk ramFS
	var content [9000]byte
	var pin runtime.Pinner
	for _, ptr := range []any{&pg, &data, &disk, &content} {
		pin.Pin(ptr)
	}
	defer pin.Unpin()
	content[8191], content[8192] = 21, 22
	pg[0], pg[1], pg[2], pg[3] = 1, 183, uint64(uintptr(unsafe.Pointer(&data))), 8192
	pg[21], pg[22], pg[28], pg[29] = 56, 56, 1000, 1000
	pg[32], pg[33] = uint64(uintptr(unsafe.Pointer(&disk))), uint64(unsafe.Sizeof(disk))
	pg[500], pg[501] = nativeVolume, 7
	const path = "srv/test/file"
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if op == 20 {
			if a != 0 {
				return 0
			}
			copy((*[4096]byte)(address(b))[:], path)
			return uint64(len(path))
		}
		if op == 19 {
			if d == 0 {
				return uint64(len(content))
			}
			return uint64(uintptr(unsafe.Pointer(&content[c])))
		}
		t.Fatal("unexpected service", op)
		return 0
	}
	defer func() { HostGate = nil }()
	run := func(op, a, b, c, d, want uint64) {
		t.Helper()
		pg[4], pg[5], pg[6], pg[7] = a, b, c, d
		if got := Entry(op, uint64(uintptr(unsafe.Pointer(&pg)))); got != want {
			t.Fatalf("op %d got %d want %d", op, int64(got), int64(want))
		}
	}
	// An application can exit without opening the file service. Do not
	// import the entire catalogue just to close an uninitialized table.
	run(16, 0, 0, 0, 0, 0)
	if disk.nativeReady || tasks[56].cwd != 0 || tasks[56].root != 0 {
		t.Fatal("exit created a native root")
	}
	copy(data[:], "/"+path)
	run(1, atCWD, 0, uint64(len(path)+1), 0, 3)
	run(7, 3, 0, 0, 0, 0)
	if pg[10] != 9000 {
		t.Fatal(pg[10])
	}
	run(18, 3, 2, 8191, 0, 2)
	if data[0] != 21 || data[1] != 22 {
		t.Fatal(data[:2])
	}
	run(2, 3, 0, 0, 0, 0)
	run(16, 0, 0, 0, 0, 0)
	if !disk.nativeReady || tasks[56].cwd != 0 || tasks[56].root != 0 {
		t.Fatal("exit did not release the initialized root")
	}
	for _, f := range tasks[56].files {
		if f.index != 0 {
			t.Fatal("open description left behind")
		}
	}
	run(16, 0, 0, 0, 0, 0)
}
