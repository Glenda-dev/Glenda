//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestCloneArgs(t *testing.T) {
	s := &aioHost
	var pin runtime.Pinner
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	p := &s.p
	p[2] = uint64(uintptr(unsafe.Pointer(&s.loan[0])))
	const addr = 128
	put := func(off int, val uint64) { binary.LittleEndian.PutUint64(s.user[addr+off:], val) }
	clear(s.user[:])
	var r cloneRequest
	check := func(size uint64, want int64) {
		t.Helper()
		if rc := p.cloneArgs(addr, size, &r); rc != want {
			t.Fatalf("size %d got %d want %d", size, rc, want)
		}
	}
	check(63, -22)
	check(4097, -7)
	if p.cloneArgs(0, 64, &r) != -14 || p.cloneArgs(userLimit-8, 64, &r) != -14 {
		t.Fatal("bad pointers")
	}
	put(32, 17)
	put(64, 1)
	check(64, 0)
	if r.flags != 17 || r.stack != 0 {
		t.Fatal("fork")
	}
	check(80, -22)
	put(72, 1)
	check(80, -38)
	put(64, 0)
	put(72, 0)
	put(88, 1)
	check(89, -7)
	put(88, 0)
	check(96, 0)
	put(0, cloneClearSighand|0x4100)
	put(40, 0x80000)
	check(88, -22)
	put(48, 0x4000)
	check(88, 0)
	if r.flags != cloneClearSighand|0x4111 || r.stack != 0x84000 {
		t.Fatal("spawn")
	}
	put(0, 0x3d0f00)
	check(88, -22)
	put(32, 0)
	put(16, 0x1234)
	put(24, 0x2345)
	put(56, 0x3456)
	check(88, 0)
	if r != (cloneRequest{0x3d0f00, 0x84000, 0x2345, 0x3456, 0x1234}) {
		t.Fatal("pthread", r)
	}
	put(48, ^uint64(0))
	check(88, -22)
	put(48, 0)
	put(40, 0)
	put(0, 0x1000)
	put(8, 0x5000)
	check(88, 0)
	if r.parent != 0x5000 {
		t.Fatal("pidfd")
	}
	put(0, 0x80)
	check(88, -22)
	put(0, 0x400000)
	check(88, -22)
	put(0, cloneClearSighand|0x800)
	check(88, -22)
	put(0, 0x20000000)
	check(88, -38)
	put(0, 0x100)
	check(88, -38)
}
