//go:build !glendaguest

package guestfiles_test

import (
	"testing"
	"unsafe"

	files "glenda/services/unix/unix-files/guest"
	sockets "glenda/services/unix/unix-socket/guest"
)

func TestStreamRights(t *testing.T) {
	s := setup(t, 183, nil)
	old := files.HostGate
	files.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h != 13 {
			return old(g, h, op, a, b, c, d)
		}
		frame := s.p
		frame[4], frame[5], frame[6], frame[7] = a, b, c, d
		return sockets.Entry(op, uint64(uintptr(unsafe.Pointer(&frame))))
	}
	pair := files.HostGate(8, 13, 19, 1, 1, 0, 0)
	if int64(pair) < 0 {
		t.Fatal("socketpair", int64(pair))
	}
	s.check(3, 30, uint64(uint32(pair)), 0, 0, 0)
	s.check(4, 30, pair>>32, 0, 0, 0)
	s.check(5|6<<32, 20, 0x800, 0, 0, 0)
	s.check(-9, 44, 3, 1, 0, 127)
	s.check(-95, 44, 3, 1, 0, 4)
	s.check(-22, 44, 3, 0, 0, 6)
	s.check(-95, 44, 3, 1, 0x80, 6)
	s.check(0, 22, 4, 0x541b, 4, 0)
	if s.buf[0] != 0 {
		t.Fatal("failed send queued a byte")
	}
	for i := 0; i < 16; i++ {
		s.buf[0] = byte(i)
		s.check(1, 44, 3, 1, 0, 6)
	}
	s.check(-105, 44, 3, 1, 0, 6)
	s.check(0, 2, 6, 0, 0, 0)
	s.check(-11, 3, 5, 1, 0, 0) // queued writer remains live
	s.check(1|7<<32, 45, 4, 16, 2, 3)
	s.check(1, 11, 6, 1, 0, 0)
	s.check(0, 2, 6, 0, 0, 0)
	for i := 0; i < 16; i++ {
		s.check(1|129<<32, 45, 4, 16, 0, 0)
		if s.buf[0] != byte(i) {
			t.Fatal("lost byte or crossed ancillary boundary", i)
		}
	}
	s.check(0, 3, 5, 1, 0, 0)
	s.check(-11, 45, 4, 1, 0, 1)
}

func TestAsyncStream(t *testing.T) {
	s := setup(t, 183, nil)
	old := files.HostGate
	n := 0
	files.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h == 8 && op == 20 {
			if a != 123 || b != 120 || c != 130 {
				t.Fatalf("wrong owner %d %d %d", a, b, c)
			}
			n++
			return 0
		}
		if h != 13 {
			return old(g, h, op, a, b, c, d)
		}
		frame := s.p
		frame[4], frame[5], frame[6], frame[7] = a, b, c, d
		return sockets.Entry(op, uint64(uintptr(unsafe.Pointer(&frame))))
	}
	pair := files.HostGate(8, 13, 19, 1, 1, 0, 0)
	s.check(3, 30, uint64(uint32(pair)), 0, 0, 0)
	s.check(4, 30, pair>>32, 0, 0, 0)
	s.p[26], s.p[28] = 120, 130
	s.buf[0] = 1
	s.check(-14, 22, 4, 0x5452, 1, 0)
	s.check(0, 22, 4, 0x5452, 4, 0)
	s.check(-95, 11, 4, 8, 124, 0)
	s.check(0, 11, 4, 9, 0, 0)
	s.check(1, 58, 3, 1, 0, 0)
	s.check(0, 11, 4, 8, 123, 0)
	s.p[26], s.p[28] = 5, 6
	s.check(5, 11, 4, 0, 0, 0)
	s.check(123, 11, 5, 9, 0, 0)
	s.check(0x2002, 11, 5, 3, 0, 0)
	s.check(-95, 58, 3, 1, 0x80, 0)
	if n != 0 {
		t.Fatal("unexpected SIGIO")
	}
	s.check(1, 4, 3, 1, 0, 0)
	s.check(1, 58, 3, 1, 0, 0)
	s.check(0, 11, 4, 4, 0, 0)
	s.check(1, 4, 3, 1, 0, 0)
	if n != 2 {
		t.Fatal("unexpected SIGIO count", n)
	}
	s.check(0, 11, 4, 4, 0x2000, 0)
	s.check(0, 2, 4, 0, 0, 0)
	s.check(0, 2, 3, 0, 0, 0)
	if n != 3 {
		t.Fatal("missing final close")
	}
}
