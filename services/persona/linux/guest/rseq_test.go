//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

// Reuse the checked-copy gate used by the persona's AIO tests.
func TestRseq(t *testing.T) {
	s := &aioHost
	var pin runtime.Pinner
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	p := &s.p
	p[2] = uint64(uintptr(unsafe.Pointer(&s.loan[0])))
	put := func(off int, v uint64) { binary.LittleEndian.PutUint64(s.user[off:], v) }
	get := func(off int) uint64 { return binary.LittleEndian.Uint64(s.user[off:]) }
	const addr, cs, sig = 32, 128, 0x53053053
	var w task
	call := func(a, n, f, g uint64, want int64) {
		t.Helper()
		if r := p.syscall(&w, 293, a, n, f, g, 0, 0); r != want {
			t.Fatalf("registration returned %d, want %d", r, want)
		}
	}
	call(0, 32, 0, sig, -14)
	call(addr, 31, 0, sig, -22)
	call(addr+1, 32, 0, sig, -22)
	call(addr, 32, 2, sig, -22)
	call(addr, 32, 1, sig, -22)
	call(userLimit-32, 33, 0, sig, -14)
	put(addr, ^uint64(0))
	put(addr+8, cs)
	put(addr+16, 0)
	put(addr+20, ^uint64(0))
	call(addr, 32, 0, sig, 0)
	if get(addr)|get(addr+8)|get(addr+20) != 0 {
		t.Fatal("stale TLS")
	}
	call(addr, 32, 0, sig, -16)
	call(addr, 32, 0, 0, -1)
	call(addr, 32, 1, 0, -1)
	call(addr, 33, 1, sig, -22)
	call(addr+32, 32, 1, sig, -22)
	set := func() {
		put(addr+8, cs)
		put(addr+16, 0)
		put(cs, 0)
		put(cs+8, 400)
		put(cs+16, 16)
		put(cs+24, 500)
		put(496, sig)
		p[64] = 400
	}
	for _, pc := range []uint64{399, 400, 415, 416} {
		set()
		p[64] = pc
		want := pc
		if pc >= 400 && pc < 416 {
			want = 500
		}
		if !p.rseqResume(&w) || p[64] != want || get(addr+8) != 0 {
			t.Fatalf("fixup at PC %d", pc)
		}
	}
	for _, bad := range []struct {
		off   int
		value uint64
	}{
		{addr + 8, userLimit}, {addr + 16, 1}, {cs, 1}, {cs, 1 << 32}, {cs + 8, userLimit}, {cs + 16, ^uint64(0)}, {cs + 24, 3}, {cs + 24, 401}, {cs + 24, userLimit}, {496, 0},
	} {
		set()
		put(bad.off, bad.value)
		if p.rseqResume(&w) || p[64] != 400 {
			t.Fatalf("accepted %+v", bad)
		}
	}
	set()
	call(addr, 32, 1, sig, 0)
	if get(addr) != 0xffffffff00000000 || w.rseq.addr != 0 || !p.rseqResume(&w) || p[64] != 400 {
		t.Fatal("unregister")
	}
	call(addr, 64, 0, sig, 0)
	call(addr, 64, 1, sig, 0)
}
