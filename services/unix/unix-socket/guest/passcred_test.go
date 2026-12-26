package guest

import (
	"testing"
	"unsafe"
)

func TestPassCred(t *testing.T) {
	var data [256]byte
	p := page{3: 256, 18: 41, 26: 101, 27: 102, 28: 501, 29: 502}
	call := func(op, id, b, c, d uint64) int64 {
		p[4], p[5], p[6], p[7] = id, b, c, d
		return p.dispatch(op, loan{unsafe.Pointer(&data[0])})
	}
	for _, kind := range []uint64{1, 2, 5} {
		pair := uint64(call(19, 1, kind, 40, 0))
		a, b := uint64(uint32(pair)), pair>>32
		if call(17, b, 12, 0, 0) != 0 || call(16, b, 12, 7, 0) != 0 || call(17, b, 12, 0, 0) != 1 {
			t.Fatal("option")
		}
		for _, pid := range []uint64{41, 42} {
			p[18] = pid
			data[0], data[1] = 'x', byte(pid)
			if call(5, a, 2, 0, 0) != 2 {
				t.Fatal("send")
			}
		}
		p[18] = 99
		for _, pid := range []uint64{41, 42} {
			for _, flags := range []uint64{2, 0} {
				if call(6, b, 64, flags, 0) != 2 || p[16] != pid || p[17] != 101|102<<32 || data[1] != byte(pid) {
					t.Fatal("credential or message boundary", kind, pid, flags, p[16], p[17])
				}
			}
		}
		if call(16, b, 12, 0, 0) != 0 || call(5, a, 1, 0, 0) != 1 || call(6, b, 1, 0, 0) != 1 || p[16] != 0 {
			t.Fatal("disabled")
		}
		call(2, a, 0, 0, 0)
		call(2, b, 0, 0, 0)
	}
	a := uint64(call(1, 1, 1, 0, 0))
	defer call(2, a, 0, 0, 0)
	copy(data[:], "\x00absent")
	if call(16, a, 12, 1, 0) != 0 || call(4, a, 7, 0, 41) != -111 || call(8, a, 0, 0, 0) != 6 || data[0] != 0 {
		t.Fatal("abstract connect or autobind")
	}
}
