//go:build !glendaguest

package guestnetwork_test

import (
	"runtime"
	"testing"
	"unsafe"

	sockets "glenda/services/unix/unix-socket/guest"
)

type fixture struct {
	page [512]uint64
	data [4096]byte
}

func newFixture(t *testing.T) *fixture {
	f := &fixture{}
	var pin runtime.Pinner
	pin.Pin(f)
	t.Cleanup(pin.Unpin)
	f.page[2] = uint64(uintptr(unsafe.Pointer(&f.data)))
	f.page[3] = uint64(len(f.data))
	return f
}

func (f *fixture) call(op, a, b, c, d uint64) int64 {
	f.page[4], f.page[5], f.page[6], f.page[7] = a, b, c, d
	return int64(sockets.Entry(op, uint64(uintptr(unsafe.Pointer(&f.page)))))
}

func TestDatagramPath(t *testing.T) {
	f := newFixture(t)
	recv := uint64(f.call(1, 1, 2, 0, 0))
	send := uint64(f.call(1, 1, 2, 0, 0))
	defer f.call(2, recv, 0, 0, 0)
	defer f.call(2, send, 0, 0, 0)
	copy(f.data[:], "/dev/log")
	if f.call(3, recv, 8, 0, 0) != 0 || f.call(21, 8, 0, 0, 0) != int64(recv) || f.call(4, send, 8, 0, 0) != 0 {
		t.Fatal("bind, lookup and connect")
	}
	if f.call(21, 8, 1, 0, 0) != int64(recv) || f.call(21, 8, 0, 0, 0) != -2 {
		t.Fatal("unlink")
	}
	copy(f.data[:], "message")
	if f.call(5, send, 7, 0, 0) != 7 || f.call(7, recv, 1, 0, 0) != 1 {
		t.Fatal("connected peer after unlink")
	}
	clear(f.data[:])
	if f.call(6, recv, 3, 2, 0) != 3 || string(f.data[:3]) != "mes" {
		t.Fatal("peek")
	}
	if f.call(6, recv, 4, 32, 0) != 7 || string(f.data[:4]) != "mess" || f.call(6, recv, 4, 0, 0) != -11 {
		t.Fatal("datagram truncation")
	}
}

func TestStreamPair(t *testing.T) {
	f := newFixture(t)
	pair := uint64(f.call(19, 1, 1, 0, 0))
	a, b := pair&0xffffffff, pair>>32
	defer f.call(2, b, 0, 0, 0)
	copy(f.data[:], "hello")
	if f.call(5, a, 5, 0, 0) != 5 || f.call(2, a, 0, 0, 0) != 0 {
		t.Fatal("send and close")
	}
	clear(f.data[:])
	if f.call(6, b, 2, 0, 0) != 2 || string(f.data[:2]) != "he" || f.call(6, b, 5, 0, 0) != 3 || string(f.data[:3]) != "llo" || f.call(6, b, 5, 0, 0) != 0 {
		t.Fatal("stream drain")
	}
}
