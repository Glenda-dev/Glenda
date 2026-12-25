//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestPipePeekAndConsume(t *testing.T) {
	var pin runtime.Pinner
	defer pin.Unpin()
	p := new([512]uint64)
	b := new([4 << 20]byte)
	pin.Pin(p)
	pin.Pin(b)
	p[2], p[3] = uint64(uintptr(unsafe.Pointer(b))), capacity
	call := func(op, n uint64) uint64 {
		p[5] = n
		return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
	}
	p[4] = call(1, 0)
	id := p[4]
	if call(7, 1) != again || call(8, 1) != invalid || call(7, capacity+1) != fault {
		t.Fatal("empty or over loan")
	}
	if call(3, capacity-1) != capacity-1 || call(2, capacity-1) != capacity-1 {
		t.Fatal("wrap setup")
	}
	copy(b[:5], "ABCDE")
	if call(3, 5) != 5 || call(7, 3) != 3 || call(6, 0) != 5 || call(8, 6) != invalid {
		t.Fatal("peek changed queue")
	}
	clear(b[:5])
	if call(7, 5) != 5 || string(b[:5]) != "ABCDE" || call(8, 2) != 2 {
		t.Fatal("wrap")
	}
	if call(4, 1) != 0 || call(7, 5) != 3 || string(b[:3]) != "CDE" || call(8, 3) != 3 || call(7, 1) != 0 {
		t.Fatal("EOF")
	}
	if call(4, 0) != 0 {
		t.Fatal("close")
	}
	fresh := call(1, 0)
	if fresh == id || call(7, 1) != badFD || call(8, 0) != badFD {
		t.Fatal("stale")
	}
	p[4] = fresh
	if call(4, 0) != 0 || call(7, 1) != badFD || call(8, 0) != badFD || call(4, 1) != 0 {
		t.Fatal("closed reader")
	}
}
