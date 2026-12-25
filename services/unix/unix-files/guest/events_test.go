//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func eventCalls(t *testing.T) (*buffer, func(int64, uint64, uint64, uint64, uint64, uint64)) {
	t.Helper()
	var pin runtime.Pinner
	var p page
	var b buffer
	pin.Pin(&p)
	pin.Pin(&b)
	p[0], p[2], p[3], p[21] = 1, uint64(uintptr(unsafe.Pointer(&b))), 8192, 60
	call := func(want int64, op, a, c, d, e uint64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = a, c, d, e
		got := int64(Entry(op, uint64(uintptr(unsafe.Pointer(&p)))))
		if got != want {
			t.Fatalf("op %d (%d,%d,%d,%d) returned %d, want %d", op, a, c, d, e, got, want)
		}
	}
	t.Cleanup(func() { defer pin.Unpin(); call(0, 16, 0, 0, 0, 0) })
	return &b, call
}

func TestEventCounter(t *testing.T) {
	b, call := eventCalls(t)
	call(-22, 34, 0, 2, 0, 0)
	call(3, 34, 2, closeExec|nonblock|1, 0, 0)
	call(1, 11, 3, 1, 0, 0)
	call(nonblock|2, 11, 3, 3, 0, 0)
	call(4, 10, 3, 0, 0, 0)
	call(-22, 3, 3, 7, 0, 0)
	call(8, 3, 3, 16, 0, 0)
	if b.load64(0) != 1 {
		t.Fatal("semaphore read")
	}
	call(8, 3, 4, 8, 0, 0)
	call(-11, 3, 3, 8, 0, 0)
	call(4, 21, 3, 5, 0, 0)
	b.store64(0, ^uint64(0))
	call(-22, 4, 3, 8, 0, 0)
	b.store64(0, ^uint64(1))
	call(8, 4, 3, 8, 0, 0)
	call(1, 21, 4, 5, 0, 0)
	b.store64(0, 1)
	call(-11, 4, 3, 8, 0, 0)
	call(0, 15, 0, 0, 0, 0)
	call(-9, 3, 3, 8, 0, 0)
	call(8, 3, 4, 8, 0, 0)
	call(5, 21, 4, 5, 0, 0)
}

func TestEpollCounter(t *testing.T) {
	b, call := eventCalls(t)
	call(3, 35, closeExec, 0, 0, 0)
	call(4, 34, 0, nonblock, 0, 0)
	call(-22, 36, 3, 1, 3, 0)
	call(-2, 36, 3, 2, 4, 0)
	const tag = 0xabcdef1234567890
	b.store64(0, edge|1)
	b.store64(8, tag)
	call(0, 36, 3, 1, 4, 0)
	call(-17, 36, 3, 1, 4, 0)
	call(0, 37, 3, 128, 0, 0)
	b.store64(0, 8)
	call(8, 4, 4, 8, 0, 0)
	call(1, 21, 3, 1, 0, 0)
	call(1, 21, 3, 1, 0, 0)
	call(1, 37, 3, 128, 0, 0)
	if b.load64(0) != 1 || b.load64(8) != tag {
		t.Fatal("epoll payload")
	}
	call(0, 37, 3, 1, 0, 0)
	call(8, 3, 4, 8, 0, 0)
	call(8, 4, 4, 8, 0, 0)
	call(1, 37, 3, 1, 0, 0)
	b.store64(0, 1|oneShot)
	call(0, 36, 3, 3, 4, 0)
	call(1, 37, 3, 1, 0, 0)
	call(0, 37, 3, 1, 0, 0)
	b.store64(0, 1)
	call(0, 36, 3, 3, 4, 0)
	call(1, 37, 3, 1, 0, 0)
	call(1, 37, 3, 1, 0, 0)
	call(5, 10, 4, 0, 0, 0)
	call(0, 2, 4, 0, 0, 0)
	call(4, 34, 1, 0, 0, 0)
	call(-2, 36, 3, 2, 4, 0)
	call(1, 37, 3, 1, 0, 0)
	call(0, 2, 5, 0, 0, 0)
	call(0, 37, 3, 1, 0, 0)
	call(0, 36, 3, 1, 4, 0)
	call(0, 36, 3, 2, 4, 0)
	call(0, 37, 3, 1, 0, 0)
}
