//go:build !glendaguest

package guest

import (
	"encoding/binary"
	"testing"
	"unsafe"
)

func TestRouteSocket(t *testing.T) {
	var data [4096]byte
	p := page{3: uint64(len(data))}
	buf := loan{unsafe.Pointer(&data[0])}
	call := func(op, a, b, c, d uint64) int64 {
		p[4], p[5], p[6], p[7] = a, b, c, d
		return p.dispatch(op, buf)
	}
	open := func() uint64 {
		id := call(1, 16, 3, 42, 0)
		if id <= 0 {
			t.Fatal("create", id)
		}
		t.Cleanup(func() { call(2, uint64(id), 0, 0, 0) })
		return uint64(id)
	}
	id := open()
	other := open()
	if call(3, id, 0, 0, 0) != 0 || call(8, id, 0, 0, 0) != 42 || call(3, other, 42, 0, 0) != -98 ||
		call(3, id, 3, 0, 0) != -22 || call(3, other, 0, 0, 0) != 0 || call(8, other, 0, 0, 0) < 1<<31 {
		t.Fatal("autobind or collision")
	}
	if call(7, id, 5, 0, 0) != 4 || call(6, id, 1, 0, 0) != -11 || call(5, id, 100, 12, 0) != -111 || call(5, id, 15, 0, 0) != -22 {
		t.Fatal("empty socket or invalid destination")
	}
	request := func(n, op, flags uint64) {
		clear(data[:])
		binary.LittleEndian.PutUint32(data[:4], uint32(n))
		binary.LittleEndian.PutUint16(data[4:6], uint16(op))
		binary.LittleEndian.PutUint16(data[6:8], uint16(flags))
		binary.LittleEndian.PutUint32(data[8:12], 123)
	}
	reads := 0
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h != 15 || op != 14 || a != 0 && a != 14 {
			t.Fatal("unexpected network method", h, op, a)
		}
		if a == 0 {
			return 1
		}
		reads++
		clear(data[:144])
		for key, v := range map[int]uint64{1: 0x563412005452, 2: 0x0a00020f, 3: 24, 4: 0x0a000202, 12: 1500} {
			binary.LittleEndian.PutUint64(data[(key-1)*8:], v)
		}
		return 144
	}
	defer func() { HostGate = nil }()
	request(20, getLink, 0x301)
	if call(5, id, 20, 0, 0) != 20 || call(7, id, 5, 0, 0) != 5 {
		t.Fatal("dump")
	}
	n := call(6, id, 0, 2|32, 0)
	if n <= 32 || n >= 4096-8 || call(6, id, 8, 2|32, 0) != n || call(6, id, 4000, 0, 0) != n ||
		buf.le(4, 2) != 16 || buf.le(8, 4) != 123 || buf.le(12, 4) != 42 || buf.le(20, 4) != 1 ||
		buf.le(buf.le(0, 4)+20, 4) != 2 {
		t.Fatal("truncated peek or dump header", n)
	}
	if call(6, id, 128, 0, 0) != 20 || buf.le(4, 2) != 3 || buf.le(8, 4) != 123 || call(7, id, 1, 0, 0) != 0 {
		t.Fatal("missing NLMSG_DONE")
	}
	request(16, 24, 1)
	if call(5, id, 16, 0, 0) != 16 || call(6, id, 128, 0, 0) != 36 || buf.le(4, 2) != 2 || int32(buf.le(16, 4)) != -1 || buf.le(24, 2) != 24 || buf.le(28, 4) != 123 {
		t.Fatal("write permission or error header")
	}
	if call(16, id, 10, 1, 0) != 0 || call(17, id, 10, 0, 0) != 1 {
		t.Fatal("strict option")
	}
	request(36, getLink, 0x301)
	binary.LittleEndian.PutUint32(data[32:], 4|255<<16)
	if call(5, id, 36, 0, 0) != 36 || call(6, id, 128, 0, 0) != 36 || int32(buf.le(16, 4)) != -95 || reads != 1 {
		t.Fatal("unknown strict attribute reached service", reads)
	}
	request(36, getLink, 0x301)
	binary.LittleEndian.PutUint32(data[32:], 6|3<<16)
	if call(5, id, 36, 0, 0) != 36 || call(6, id, 128, 0, 0) != 36 || int32(buf.le(16, 4)) != -22 {
		t.Fatal("truncated attribute")
	}
	s := find(id)
	for j := 0; j < 15; j++ {
		request(16, 24, 1)
		if call(5, id, 16, 0, 0) != 16 {
			t.Fatal("queue fill", j)
		}
	}
	used := s.used
	request(20, getAddr, 0x301)
	if call(5, id, 20, 0, 0) != -11 || s.count != 15 || s.used != used {
		t.Fatal("partial multipart publication")
	}
	for j := 0; j < 15; j++ {
		if call(6, id, 128, 0, 0) != 36 || int32(buf.le(16, 4)) != -1 {
			t.Fatal("pending record changed")
		}
	}
	if call(2, other, 0, 0, 0) != 0 || call(8, other, 0, 0, 0) != -9 {
		t.Fatal("closed socket")
	}
	if call(2, id, 0, 0, 0) != 0 || call(3, open(), 42, 0, 0) != 0 {
		t.Fatal("bind not released")
	}
}
