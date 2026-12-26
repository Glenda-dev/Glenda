//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestLoongSignalVectorContext(t *testing.T) {
	s := &aioHost
	var pin runtime.Pinner
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	p := &s.p
	defer func() { *p = page{} }()
	for _, tc := range []struct{ wide, size, header, align uint64 }{
		{0, 1136, 544<<32 | 0x53580001, 16},
		{1, 1648, 1056<<32 | 0x41535801, 32},
	} {
		for top := uint64(4064); top <= 4096; top += 16 {
			*p = page{1: 258, 2: uint64(uintptr(unsafe.Pointer(&s.loan[0]))), 3: 4096,
				21: 2, 34: 0x2000, 35: top, 36: 77, 64: 0x80000000, 68: 0xa5_12345678, 255: tc.wide}
			for j := uint64(0); j < 64; j++ {
				p[69+j], p[256+j] = 100+j, 1000+j
			}
			clear(s.user[:])
			var thread task
			thread.sigmask = 2
			thread.actions[10][0] = 0xabc0
			if p.writeSignalFrame(&thread, 10, 2, 0, nil) != 0 {
				t.Fatal("frame delivery")
			}
			sp := p[35]
			if sp+tc.size > top || top-(sp+tc.size) >= tc.align || (sp+592)%tc.align != 0 {
				t.Fatal("stack or vector alignment", top, sp)
			}
			frame := s.user[sp : sp+tc.size]
			read := func(i uint64) uint64 { return binary.LittleEndian.Uint64(frame[i:]) }
			if read(576) != tc.header || read(tc.size-32) != 0x0100010000010001 || read(tc.size-24) != 0x12345678 || read(tc.size-16) != 0 {
				t.Fatalf("wrong context layout %#x %#x", read(576), read(tc.size-32))
			}
			for i := uint64(0); i < 32; i++ {
				off := 592 + tc.align*i
				if read(off) != 100+2*i || read(off+8) != 101+2*i ||
					tc.wide != 0 && (read(off+16) != 1000+2*i || read(off+24) != 1001+2*i) {
					t.Fatal("wrong register layout", i)
				}
			}
			for _, index := range []uint64{576, 580, tc.size - 16} {
				before := *p
				frame[index] ^= 1
				if p.sigreturn(&thread) != -22 || before != *p {
					t.Fatal("malformed frame changed context", index)
				}
				frame[index] ^= 1
			}
			clear(p[68:133])
			clear(p[256:320])
			if p.sigreturn(&thread) != 77 || p[35] != top || p[65] != 0x2000 || p[68] != 0xa5_12345678 ||
				p[64] != 0x80000000 || thread.sigmask != 2 || !thread.returning {
				t.Fatal("return state")
			}
			for j := uint64(0); j < 64; j++ {
				if p[69+j] != 100+j || p[256+j] != (1000+j)*tc.wide {
					t.Fatalf("wrong restored lane %d", j)
				}
			}
		}
	}
}
