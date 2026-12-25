package guest

import (
	"testing"
	"unsafe"
)

func TestPathIdentityAndCredentials(t *testing.T) {
	var data [128]byte
	p := page{3: 128}
	call := func(op, id, b, c, d uint64) int64 {
		p[4], p[5], p[6], p[7] = id, b, c, d
		return p.dispatch(op, loan{unsafe.Pointer(&data[0])})
	}
	a, b := uint64(call(1, 1, 1, 0, 0)), uint64(call(1, 1, 1, 0, 0))
	defer call(2, a, 0, 0, 0)
	defer call(2, b, 0, 0, 0)
	copy(data[:], "local")
	p[28], p[29] = 31, 32
	if call(3, a, 5, 42, 0) != 0 || call(11, a, 1, 30, 0) != 0 {
		t.Fatal("bind or listen")
	}
	if call(4, b, 5, 43, 33) != -111 {
		t.Fatal("stale pathname connected to old listener")
	}
	copy(data[:], "alias")
	p[28], p[29] = 34, 35
	if call(4, b, 5, 42, 33) != 0 {
		t.Fatal("inode alias")
	}
	c := uint64(call(12, a, 0, 0, 0))
	defer call(2, c, 0, 0, 0)
	p[28], p[29] = 99, 100
	if call(23, c, 0, 0, 0) != 0 || data[0] != 33 || data[4] != 34 || data[8] != 35 {
		t.Fatal("client credentials were not captured at connect")
	}
	if call(23, b, 0, 0, 0) != 0 || data[0] != 30 || data[4] != 31 || data[8] != 32 {
		t.Fatal("server credentials were not captured at listen")
	}
}
