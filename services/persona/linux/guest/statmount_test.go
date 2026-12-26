//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestMountABI(t *testing.T) {
	var loan, user [8192]byte
	var p page
	var pin runtime.Pinner
	pin.Pin(&loan)
	defer pin.Unpin()
	p[2], p[3] = uint64(uintptr(unsafe.Pointer(&loan[0]))), 8192
	const id = uint64(4)<<32 | 5
	const parent = uint64(1)<<32 | 4
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		if h == 0 && (op == 4 || op == 5) {
			if a == 0 || a > 8192 || c > 8192-a {
				return ^uint64(13)
			}
			if op == 4 {
				copy(user[a:a+c], loan[b:b+c])
			} else {
				copy(loan[b:b+c], user[a:a+c])
			}
			return 0
		}
		if h != 9 || op != 27 || b != id {
			t.Fatal("unexpected gate", h, op, a, b)
		}
		if a == 458 {
			p.set(0, 333)
			p.set(8, 444)
			return 2
		}
		p[8], p[9], p[10], p[11], p[12], p[13], p[14] = parent, 5, 11, 0x1cd1, 6, 6, 8
		p[15] = uint64(copy(loan[896:], "gid=5,mode=620"))
		copy(loan[1024:], "devpts")
		copy(loan[1088:], "devpts")
		copy(loan[1152:], "/dev/pts")
		return 0
	}
	defer func() { ringGate = nil }()
	le := binary.LittleEndian
	out := user[512:]
	run := func(n, size, param, cap, flags uint64, want int64) {
		le.PutUint64(user[8:], size)
		le.PutUint64(user[16:], id)
		le.PutUint64(user[24:], param)
		got := p.syscall(&task{}, n, 8, 512, cap, flags, 0, 0)
		if got != want {
			t.Fatalf("%d size=%d param=%x capacity=%d flags=%d: %d want %d", n, size, param, cap, flags, got, want)
		}
	}
	run(457, 32, ^uint64(0), 1024, 0, 0)
	for off, want := range map[int]uint64{8: mountMask, 16: 5 << 32, 24: 0x1cd1, 32: 1, 40: id, 48: parent, 56: 4<<32 | 5, 64: 11, 72: 1 << 18, 112: 1, 144: mountMask} {
		if le.Uint64(out[off:]) != want {
			t.Fatal("field", off)
		}
	}
	for off, want := range map[int]string{4: "gid=5,mode=620", 36: "devpts", 104: "/", 108: "/dev/pts", 124: "devpts"} {
		start := 512 + int(le.Uint32(out[off:]))
		if string(out[start:start+len(want)+1]) != want+"\x00" {
			t.Fatal("bad string", off)
		}
	}
	end := uint64(le.Uint32(out))
	run(457, 24, mountMask, end-1, 0, -75)
	run(457, 24, mountMask, end, 0, 0)
	run(457, 24, 32, 512, 0, -75)
	run(457, 24, 0, 512, 0, 0)
	for _, v := range out[4:512] {
		if v != 0 {
			t.Fatal("unrequested data")
		}
	}
	out[16] = 77
	run(457, 24, 2, 16, 0, 0)
	if le.Uint32(out) != 16 || out[16] != 77 {
		t.Fatal("prefix")
	}
	run(457, 23, 0, 512, 0, -22)
	run(457, 4097, 0, 512, 0, -7)
	run(457, 24|1<<32, 0, 512, 0, -22)
	run(457, 32, 0, 512, 1, -22)
	user[40] = 1
	run(457, 33, 0, 512, 0, -7)
	user[40] = 0
	run(457, 33, 0, 512, 0, 0)
	user[32] = 2
	run(457, 32, 0, 512, 0, -2)
	run(457, 24, 0, 512, 0, 0)
	user[32] = 0
	run(458, 24, 0, 1000001, 0, -75)
	run(458, 24, 1, 32, 0, -22)
	run(458, 24, 0, 0, 0, 0)
	run(458, 24, 0, 2, 2, -22)
	run(458, 24, 0, 1, 1, 1)
	if le.Uint64(out) != 333 {
		t.Fatal("list cap")
	}
	if p.mountInfo(457, 0, 512, 512, 0) != -14 || p.mountInfo(457, 8, 0, 512, 0) != -14 {
		t.Fatal("bad pointer")
	}
}
