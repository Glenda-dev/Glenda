//go:build !glendaguest

package guestfiles_test

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestFIFO(t *testing.T) {
	s := setup(t, 243, nil)
	mem := make([]byte, 16<<20)
	var pin runtime.Pinner
	pin.Pin(&mem[0])
	t.Cleanup(pin.Unpin)
	s.p[32], s.p[33] = uint64(uintptr(unsafe.Pointer(&mem[0]))), uint64(len(mem))
	s.path(0, 8, cwd, 0, "/run")
	dir := s.p[8]
	create := func() uint64 {
		t.Helper()
		copy(s.buf, "initctl")
		id := s.call(47, dir, 0010600, 7, 0)
		if id <= 0 {
			t.Fatalf("mkfifo returned %d", id)
		}
		return uint64(id)
	}
	unlink := func() {
		copy(s.buf, "initctl")
		s.check(0, 49, dir, 0, 7, 0)
	}
	id := create()
	const path = "/run/initctl"
	const nb = 0x800
	s.path(-6, 1, cwd, nb|1, path)
	s.path(3, 1, cwd, nb, path)
	s.check(0, 7, 3, 0, 0, 0)
	if s.p[8] != id || s.p[9] != 0010600 {
		t.Fatal("fstat must refer to the named FIFO")
	}
	s.check(0, 3, 3, 16, 0, 0) // no writer
	s.check(0, 21, 3, 1, 0, 0) // POLLHUP waits for the first writer
	s.path(4, 1, cwd, nb|1, path)
	s.path(5, 1, cwd, nb|1, path)
	s.check(-11, 3, 3, 16, 0, 0)
	copy(s.buf, "one")
	s.check(3, 4, 4, 3, 0, 0)
	s.check(0, 2, 4, 0, 0, 0)
	s.check(1, 21, 3, 1, 0, 0)
	unlink()
	if create() == id {
		t.Fatal("recreated FIFO aliases an unlinked node")
	}
	s.path(-6, 1, cwd, nb|1, path)
	s.check(0, 2, 5, 0, 0, 0)
	s.check(0x11, 21, 3, 1, 0, 0)
	s.check(3, 3, 3, 16, 0, 0)
	if string(s.buf[:3]) != "one" {
		t.Fatal("lost old pipe data")
	}
	s.check(0, 3, 3, 16, 0, 0)
	s.check(0, 2, 3, 0, 0, 0)
	s.path(3, 1, cwd, 2, path)
	s.check(4, 21, 3, 5, 0, 0)
	copy(s.buf, "two")
	s.check(3, 4, 3, 3, 0, 0)
	s.check(5, 21, 3, 5, 0, 0)
	s.check(3, 3, 3, 16, 0, 0)
	if string(s.buf[:3]) != "two" {
		t.Fatal("O_RDWR")
	}
	s.check(0, 2, 3, 0, 0, 0)
	// A blocked open is private to the calling thread. A writer may
	// come and go entirely before the original opener gets scheduled.
	s.check(0, 14, 2, 0, 0, 0)
	s.path(-512, 1, cwd, 0, path)
	s.check(-9, 7, 3, 0, 0, 0)
	s.check(-512, 1, 0, 1<<63, 0, 0)
	s.p[21] = 2
	s.path(3, 1, cwd, 1, path)
	copy(s.buf, "ok")
	s.check(2, 4, 3, 2, 0, 0)
	s.check(0, 16, 0, 0, 0, 0)
	s.p[21] = 1
	s.check(3, 1, 0, 1<<63, 0, 0)
	s.check(2, 3, 3, 2, 0, 0)
	if string(s.buf[:2]) != "ok" {
		t.Fatal("missed writer rendezvous")
	}
	s.check(0, 2, 3, 0, 0, 0)
	s.path(-512, 1, cwd, 0, path)
	s.check(0, 1, 0, 1<<62, 0, 0)
	s.path(-6, 1, cwd, nb|1, path)
	unlink()
}
