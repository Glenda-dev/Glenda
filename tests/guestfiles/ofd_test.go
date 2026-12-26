//go:build !glendaguest

package guestfiles_test

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestOFDRecordLocks(t *testing.T) {
	s := setup(t, 183, nil)
	mem := make([]byte, 16<<20)
	var pin runtime.Pinner
	pin.Pin(&mem[0])
	t.Cleanup(pin.Unpin)
	s.p[32], s.p[33] = uint64(uintptr(unsafe.Pointer(&mem[0]))), uint64(len(mem))
	s.path(3, 1, cwd, 0x42, "/run/passwd.lock")
	s.path(4, 1, cwd, 2, "/run/passwd.lock")
	s.check(5, 10, 3, 0, 0, 0)
	region := func(kind, start, size uint64) {
		clear(s.buf[:32])
		binary.LittleEndian.PutUint64(s.buf, kind)
		binary.LittleEndian.PutUint64(s.buf[8:], start)
		binary.LittleEndian.PutUint64(s.buf[16:], size)
	}
	// systemd-sysusers takes an exclusive whole-file OFD lock.
	region(1, 0, 0)
	for cmd := uint64(36); cmd <= 38; cmd++ {
		s.buf[24] = 1
		s.check(-22, 33, 3, cmd, 0, 0)
	}
	region(1, 0, 0)
	s.check(0, 33, 3, 38, 0, 0)
	s.check(-11, 33, 4, 37, 0, 0)
	s.check(-11, 33, 4, 38, 0, 0)
	s.check(-11, 33, 3, 6, 0, 0)
	s.check(0, 33, 5, 36, 0, 0)
	if s.buf[0] != 2 {
		t.Fatal("dup must share OFD owner")
	}
	region(2, 10, 20)
	s.check(0, 33, 5, 37, 0, 0)
	region(1, 0, 0)
	s.check(0, 33, 4, 36, 0, 0)
	if s.buf[0] != 1 || binary.LittleEndian.Uint32(s.buf[24:]) != 0xffffffff || binary.LittleEndian.Uint64(s.buf[16:]) != 10 {
		t.Fatal("wrong OFD conflict")
	}
	region(1, 10, 20)
	s.check(0, 33, 4, 6, 0, 0)
	s.check(0, 33, 3, 36, 0, 0)
	if binary.LittleEndian.Uint32(s.buf[24:]) != 123 {
		t.Fatal("expected POSIX owner")
	}
	s.check(0, 14, 2, 0, 0, 0)
	s.check(0, 2, 3, 0, 0, 0)
	s.check(0, 2, 5, 0, 0, 0)
	region(1, 0, 0)
	s.check(-11, 33, 4, 37, 0, 0)
	s.p[21], s.p[22] = 2, 124
	s.check(0, 33, 5, 38, 0, 0)
	s.check(0, 16, 0, 0, 0, 0)
	s.p[21], s.p[22] = 1, 123
	region(1, 0, 0)
	s.check(0, 33, 4, 38, 0, 0)
	s.check(0, 16, 0, 0, 0, 0)
}
