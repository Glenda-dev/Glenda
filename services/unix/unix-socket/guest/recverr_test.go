package guest

import (
	"encoding/binary"
	"testing"
	"unsafe"
)

func TestUDPErrorQueue(t *testing.T) {
	var data [128]byte
	p := page{3: 128}
	gate := HostGate
	defer func() { HostGate = gate }()
	send := int64(-90)
	HostGate = func(_, _, op, _, _, _, _ uint64) uint64 {
		switch op {
		case 1:
			return 77
		case 2, 4, 7:
			return 0
		case 5:
			return uint64(send)
		case 6:
			return 3
		default:
			t.Fatal("unexpected network op", op)
			return 0
		}
	}
	call := func(op, a, b, c, d uint64) int64 {
		p[4], p[5], p[6], p[7] = a, b, c, d
		return p.dispatch(op, loan{unsafe.Pointer(&data[0])})
	}
	s := uint64(call(1, 2, 2, 0, 0))
	defer call(2, s, 0, 0, 0)
	const dst = 0x7f0000010035
	const flag = 0x2000
	if call(17, s, 11, 0, 0) != 0 || call(5, s, 10, dst, 0) != -90 || call(6, s, 16, flag, 0) != -11 {
		t.Fatal("disabled by default")
	}
	if call(16, s, 11, 42, 0) != 0 || call(17, s, 11, 0, 0) != 1 || call(6, s, 16, flag, 0) != -11 {
		t.Fatal("enabled empty queue")
	}
	if call(4, s, dst, 0, 0) != 0 || call(5, s, 10, 0, 0) != -90 || call(7, s, 0, 0, 0) != 8 {
		t.Fatal("failed connected datagram or poll")
	}
	send = -101
	if call(5, s, 10, dst+1, 0) != -101 || call(6, s, 16, 0, 0) != 3 || call(6, s, 127, flag, 0) != -14 {
		t.Fatal("queue interference")
	}
	for i, errno := range []uint64{90, 101} {
		if call(6, s, 16, flag|64|32, 0) != 0 || binary.LittleEndian.Uint64(data[16:]) != dst+uint64(i) || binary.LittleEndian.Uint64(data[24:]) != errno {
			t.Fatal("wrong queued error or destination", i)
		}
	}
	if call(6, s, 16, flag, 0) != -11 || call(7, s, 0, 0, 0) != 0 {
		t.Fatal("drained")
	}
	send = -11
	if call(5, s, 10, dst, 0) != -11 || call(7, s, 0, 0, 0) != 0 {
		t.Fatal("queued transient backpressure")
	}
	send = -90
	call(5, s, 10, dst, 0)
	if call(16, s, 11, 0, 0) != 0 || call(17, s, 11, 0, 0) != 0 || call(6, s, 16, flag, 0) != -11 {
		t.Fatal("disable did not purge")
	}
	tcp := uint64(call(1, 2, 1, 0, 0))
	defer call(2, tcp, 0, 0, 0)
	if call(16, tcp, 11, 1, 0) != -92 {
		t.Fatal("enabled on TCP")
	}
}
