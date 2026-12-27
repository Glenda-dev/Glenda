//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestProbeSelectedHarts(t *testing.T) {
	var p page
	var loan, user [192]byte
	var pinned runtime.Pinner
	pinned.Pin(&loan)
	defer pinned.Unpin()
	p[2], p[3] = uint64(uintptr(unsafe.Pointer(&loan[0]))), uint64(len(loan))
	ids := [...]uint64{1, 33, 64, 255}
	reads := uint64(0)
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h == 0 {
			switch op {
			case 4, 5:
				if a == 0 || a+c > uint64(len(user)) {
					return ^uint64(13)
				}
				if op == 4 {
					copy(user[a:a+c], loan[b:b+c])
				} else {
					copy(loan[b:b+c], user[a:a+c])
				}
				return 0
			case 20:
				if a == 12 {
					if c == 1 {
						return ^uint64(21)
					}
					p[12], p[13] = uint64(len(ids)), 256
					return ids[b]
				}
			case 27:
				if a == 3 {
					return 10_000_000
				}
				if b != 1 && b != 33 && b != 64 && b != 255 {
					t.Fatalf("unexpected hart %d", b)
				}
				reads++
				if b == 255 && a == 1 {
					return 15
				}
				return 7
			}
		}
		t.Fatalf("unexpected gate (%d, %d, %d, %d, %d, %d)", h, op, a, b, c, d)
		return 0
	}
	defer func() { ringGate = nil }()
	put := func(i int, x uint64) { binary.LittleEndian.PutUint64(user[i:], x) }
	get := func(i int) uint64 { return binary.LittleEndian.Uint64(user[i:]) }
	put(8, 0)
	put(24, 1)
	put(40, 8)
	put(56, 0x123456)
	if p.hwprobe(8, 4, 0, 0, 0) != 0 || get(16) != 7 || get(32) != ^uint64(0) ||
		get(48) != 10_000_000 || get(56) != ^uint64(0) || get(64) != 0 || reads != 8 {
		t.Fatal("mixed harts", user, reads)
	}
	if p.hwprobe(8, 1, 32, 96, 0) != -22 || p.hwprobe(8, 1, 8, 0, 0) != -14 ||
		p.hwprobe(8, 1, 0, 0, 1) != -22 || p.hwprobe(8, 1, 32, 96, 2) != -22 {
		t.Fatal("invalid set")
	}
	put(32, 15)
	if p.hwprobe(24, 1, 32, 96, 1) != 0 || get(96) != 0 || get(104) != 0 || get(112) != 0 ||
		get(120) != 1<<63 || get(32) != 15 {
		t.Fatal("WHICH_CPUS per-hart selection", user)
	}
	if p.hwprobe(24, 1, 32, 96, 0) != 0 || get(32) != 15 {
		t.Fatal("selected hart")
	}
	put(96, 1<<33|4)
	put(120, 0)
	put(8, 4)
	put(16, 3)
	if p.hwprobe(8, 1, 32, 96, 1) != 0 || get(96) != 1<<33 {
		t.Fatal("online intersection")
	}
	put(16, 4)
	if p.hwprobe(8, 1, 32, 96, 1) != 0 || get(96) != 0 {
		t.Fatal("unavailable feature")
	}
	put(8, 0x123456)
	put(16, 9)
	if p.hwprobe(8, 1, 32, 96, 1) != 0 || get(96)|get(104)|get(120) != 0 || get(8) != ^uint64(0) || get(16) != 0 {
		t.Fatal("unknown key")
	}
	user[97] = 77
	if p.hwprobe(8, 0, 1, 96, 1) != 0 || user[96] != 2 || user[97] != 77 {
		t.Fatal("short mask")
	}
}
