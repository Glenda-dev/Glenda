//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestLocalErrorControl(t *testing.T) {
	s := &aioHost
	var pin runtime.Pinner
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	p := &s.p
	*p = page{2: uint64(uintptr(unsafe.Pointer(&s.loan[0]))), 3: 4096}
	defer func() { *p = page{} }()
	le := binary.LittleEndian
	for _, length := range []uint64{0, 8, 16, 20, 48, 64} {
		clear(s.user[:])
		p.set(0, 0x7f0000010035)
		p.set(8, 90)
		le.PutUint32(s.user[136:], 16)
		if r := p.finishMessage(2, 0, 0, 0x2000, 256, 136, 128, true, socketControl{addr: 320, size: length}, 0, 0, 1024, 0); r != 0 {
			t.Fatal("finish", r)
		}
		if le.Uint16(s.user[256:]) != 2 || binary.BigEndian.Uint16(s.user[258:]) != 53 || binary.BigEndian.Uint32(s.user[260:]) != 0x7f000001 {
			t.Fatal("destination")
		}
		want := min(length, 48)
		flags := uint32(0x2000)
		if length < 48 {
			flags |= 8
		}
		if length < 16 {
			want = 0
		}
		if le.Uint64(s.user[168:]) != want || le.Uint32(s.user[176:]) != flags {
			t.Fatal("control truncation", length)
		}
		if want != 0 && (le.Uint64(s.user[320:]) != want || le.Uint64(s.user[328:]) != 11<<32) {
			t.Fatal("cmsghdr")
		}
		if want == 48 && (le.Uint64(s.user[336:]) != 1<<32|90 || le.Uint64(s.user[344:]) != 0 || le.Uint64(s.user[352:]) != 0 || le.Uint64(s.user[360:]) != 0) {
			t.Fatal("extended error")
		}
	}
}
