//go:build glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestCredentialControl(t *testing.T) {
	s := &aioHost
	var pin runtime.Pinner
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	p := &s.p
	p[2] = uint64(uintptr(unsafe.Pointer(&s.loan[0])))
	for _, v := range []struct{ capacity, right, want, flags uint64 }{
		{0, 0, 0, 8}, {15, 0, 0, 8}, {22, 0, 22, 8}, {28, 0, 28, 0}, {32, 129, 32, 8}, {52, 6, 52, 0}, {128, 6, 56, 0},
	} {
		var flags uint64
		n := p.credentialControl(socketControl{addr: 80, size: v.capacity, pid: 42, ids: 7 | 8<<32}, v.right, &flags)
		if n != v.want || flags != v.flags {
			t.Fatal(v, n, flags)
		}
		if n >= 28 && (p.word(0) != 28 || p.word(8) != 1|2<<32 || p.word(16) != 42|7<<32 || p.word(24) != 8) {
			t.Fatal("credentials")
		}
		if n >= 52 && (p.word(32) != 20 || p.word(40) != 1|1<<32 || p.word(48) != 5) {
			t.Fatal("rights")
		}
	}
}
