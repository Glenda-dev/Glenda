//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"

	comm "glenda/services/unix/communication/guest"
)

// Use the actual pipe service, including its generation and loan checks.
// Inject failures only in the file backend.
func spliceGate(t *testing.T, p *page, write func(uint64, uint64) uint64) {
	t.Helper()
	var pin runtime.Pinner
	bank := new([512]uint64)
	pin.Pin(bank)
	t.Cleanup(pin.Unpin)
	HostGate = func(_, h, op, id, b, c, d uint64) uint64 {
		if h == vfs && op == 6 && id == 18 && d == 0 && write != nil {
			return write(b, c)
		}
		if h != communication || d != 0 {
			t.Fatal("unexpected routing", h, op)
		}
		bank[2], bank[3], bank[4], bank[5], bank[6] = p[2], p[3], id, b, c
		return comm.Entry(op, uint64(uintptr(unsafe.Pointer(bank))))
	}
}
func newStream(t *testing.T, p *page) uint64 {
	id := p.ipc(1, 0, 0, 0)
	if int64(id) < 0 {
		t.Fatal("pipe allocation")
	}
	t.Cleanup(func() {
		if p.ipc(4, id, 0, 0) != 0 || p.ipc(4, id, 1, 0) != 0 {
			t.Fatal("pipe cleanup")
		}
	})
	return id
}
func TestSpliceShortCommit(t *testing.T) {
	f, p, src, dst := rangeFiles(t)
	var result uint64
	spliceGate(t, p, func(off, n uint64) uint64 {
		if off != 97 || n != 7 || string(p.data()[:7]) != "payload" {
			t.Fatal("payload", off, n)
		}
		return result
	})
	id := newStream(t, p)
	src.kind, src.inode = pipe, id
	copy(p.data()[:7], "payload")
	if p.ipc(3, id, 7, 0) != 7 {
		t.Fatal("seed")
	}
	for _, r := range []uint64{noSpace, ioError, 0, 3} {
		result = r
		if got := f.splice(p, pair34, currentPos, currentPos, 1<<30); got != r {
			t.Fatal("write result", got)
		}
		if r != 3 && (dst.offset != 97 || p.ipc(6, id, 0, 0) != 7) {
			t.Fatal("consumed after failed write")
		}
	}
	if dst.offset != 100 || p[8] != 18 || p[9] != 97 || p.ipc(2, id, 7, 0) != 4 || string(p.data()[:4]) != "load" {
		t.Fatal("short write lost suffix")
	}
}
func TestSplicePipeCapacity(t *testing.T) {
	f, p, src, dst := rangeFiles(t)
	spliceGate(t, p, nil)
	r, w := newStream(t, p), newStream(t, p)
	src.kind, src.inode = pipe, r
	dst.kind, dst.inode = pipe, w
	if p.ipc(3, w, pipeBytes-2, 0) != pipeBytes-2 {
		t.Fatal("fill")
	}
	copy(p.data()[:5], "ABCDE")
	if p.ipc(3, r, 5, 0) != 5 {
		t.Fatal("seed")
	}
	if f.splice(p, pair34, currentPos, currentPos, 5) != 2 || p.ipc(6, r, 0, 0) != 3 {
		t.Fatal("space limit")
	}
	if f.splice(p, pair34, currentPos, currentPos, 5) != pipeAgain || p[8] != 4 {
		t.Fatal("writer wait")
	}
	src.flags = nonblock
	if f.splice(p, pair34, currentPos, currentPos, 5) != pipeAgain || p[8] != 0 {
		t.Fatal("nonblocking wait")
	}
	if p.ipc(2, w, pipeBytes, 0) != pipeBytes || string(p.data()[pipeBytes-2:pipeBytes]) != "AB" {
		t.Fatal("missing prefix")
	}
	if f.splice(p, pair34, currentPos, currentPos, 5) != 3 || p.ipc(2, w, 5, 0) != 3 || string(p.data()[:3]) != "CDE" {
		t.Fatal("missing suffix")
	}
	src.flags = 0
	if f.splice(p, pair34, currentPos, currentPos, 5) != pipeAgain || p[8] != 1 {
		t.Fatal("reader wait")
	}
	if f.splice(p, pair34|1<<31, currentPos, currentPos, 1) != badFD {
		t.Fatal("reserved selector")
	}
}
