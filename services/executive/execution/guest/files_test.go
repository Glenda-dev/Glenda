//go:build !glendaguest

package guest

import (
	"encoding/binary"
	stream "glenda/services/unix/communication/guest"
	files "glenda/services/unix/unix-files/guest"
	socket "glenda/services/unix/unix-socket/guest"
	"runtime"
	"testing"
	"unsafe"
)

// Exercise the actual Files service behind the same bounded loans used by
// the native adapter. Only copying and the immutable root catalogue are local.
func TestFilesPeer(t *testing.T) {
	var pin runtime.Pinner
	defer pin.Unpin()
	addr := func(b []byte) uint64 {
		pin.Pin(&b[0])
		return uint64(uintptr(unsafe.Pointer(&b[0])))
	}
	data, user, disk := make([]byte, 8192), make([]byte, 8192), make([]byte, 16<<20)
	contents := []byte("server { listen 8080; }")
	const path = "usr/local/nginx/conf/nginx.conf"
	const base = 0x10000
	page := &residentWindow{0: 1, 1: 183, 2: addr(data), 3: 8192, 21: 55, 22: 55, 26: 1000, 27: 1000, 28: 1000, 29: 1000, 30: 022, 32: addr(disk), 33: 16 << 20, 500: 0x31414e47, 501: 7}
	pin.Pin(page)
	va := uint64(uintptr(unsafe.Pointer(page)))
	copy(user, "/"+path)
	nested := &residentWindow{}
	pin.Pin(nested)
	nestedVA := uint64(uintptr(unsafe.Pointer(nested)))
	invoke := func(h, op, a, b, c, d uint64) uint64 {
		*nested = *page
		nested[4], nested[5], nested[6], nested[7] = a, b, c, d
		if h == 11 {
			return stream.Entry(op, nestedVA)
		}
		return socket.Entry(op, nestedVA)
	}
	files.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h == 0 && op == 20 {
			if a != 0 {
				return 0
			}
			copy(unsafe.Slice((*byte)(residentPtr(b)), c), path)
			return uint64(len(path))
		}
		if h == 0 && op == 19 && string(unsafe.Slice((*byte)(residentPtr(a)), b)) == path {
			if d == 0 {
				return uint64(len(contents))
			}
			return addr(contents[c : c+d])
		}
		if h == 13 || h == 11 {
			return invoke(h, op, a, b, c, d)
		}
		t.Fatalf("unexpected files peer %d.%d", h, op)
		return 0
	}
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h == 0 && op == 31 {
			r := unsafe.Slice((*byte)(residentPtr(a)), b)
			if b != 48 || c != 3 || d != 0 || binary.LittleEndian.Uint32(r) != 6 || binary.LittleEndian.Uint64(r[4:]) != base+5016 || binary.LittleEndian.Uint64(r[36:]) != base+5048 || binary.LittleEndian.Uint32(r[44:]) != 1 {
				t.Fatal("invalid W3 transfer")
			}
			return 0
		}
		if h == 0 && op == 18 {
			return va
		}
		if h == 0 && (op == 1 || op == 2) {
			if c > uint64(len(user)) || a < base || a-base > uint64(len(user))-c {
				return errFault
			}
			buf := unsafe.Slice((*byte)(residentPtr(b)), c)
			if op == 1 {
				copy(buf, user[a-base:])
			} else {
				copy(user[a-base:], buf)
			}
			return 0
		}
		if h == 13 {
			return invoke(h, op, a, b, c, d)
		}
		if h == 9 {
			page[4], page[5], page[6], page[7] = a, b, c, d
			return files.Entry(op, va)
		}
		t.Fatal(h, op)
		return 0
	}
	defer func() { HostGate = nil; files.HostGate = nil }()
	run := func(h, op, want uint64, args ...any) {
		t.Helper()
		p := [32]uint64{0: 1, 1: 55, 2: 55, 3: 1, 4: op, 5: 8, 6: h}
		body := unsafe.Slice((*byte)(unsafe.Pointer(&p[7])), 56)
		for _, arg := range args {
			n, err := binary.Encode(body, binary.LittleEndian, arg)
			if err != nil {
				t.Fatal(err)
			}
			body = body[n:]
			p[5] += uint64(n)
		}
		if !dispatch(&p) || p[14] != 0 || p[15] != want {
			t.Fatalf("%d.%d status %d value %d, want %d", h, op, p[14], p[15], want)
		}
	}
	run(5, 3, 3, int32(-100), uint64(base), uint64(0), uint32(0), uint64(0))
	run(5, 1, uint64(len(contents)), int32(3), uint64(base+2048), uint64(256))
	if string(user[2048:2048+len(contents)]) != string(contents) {
		t.Fatal("read data")
	}
	for _, machine := range []uint64{62, 183, 243, 258} {
		page[1] = machine
		form, off := uint32(1), 48
		if machine == 258 {
			form, off = 4, 40
		}
		run(5, 23, 0, int32(3), uint64(base+1000), uint32(0x1000), uint32(0x7ff), uint64(base+1024), form)
		if binary.LittleEndian.Uint64(user[1024+off:]) != uint64(len(contents)) {
			t.Fatal("stat size", machine)
		}
		run(8, 4, 4, uint32(0x80000), int32(0), uint32(1))
		run(8, 10, 5, uint32(0), uint32(0x80800))
		event := user[4096:]
		start := 8
		if machine == 62 {
			start = 4
		}
		const token = 0x1122334455667788
		binary.LittleEndian.PutUint32(event, 0x80000001)
		binary.LittleEndian.PutUint64(event[start:], token)
		run(8, 5, 0, int32(4), int32(1), int32(5), uint64(base+4096))
		clear(event)
		binary.LittleEndian.PutUint64(user[1024:], 1)
		run(5, 2, 8, int32(5), uint64(base+1024), uint64(8))
		run(8, 6, 1, int32(4), uint64(base+4096), int32(1), uint64(0), uint64(0), uint64(8), uint32(1))
		if binary.LittleEndian.Uint64(event[start:]) != token || binary.LittleEndian.Uint32(event) != 1 {
			t.Fatal("epoll event", machine)
		}
		run(8, 3, 0, int32(6), uint64(base+5016), uint64(base+5024), uint64(base+5032), uint64(base+5064), uint64(base+5048), uint32(1))
		// A producer can notify repeatedly without the consumer draining
		// the eventfd. Each successful write after delivery is a new edge.
		poll := func(want uint64) {
			run(8, 6, want, int32(4), uint64(base+4096), int32(1), uint64(0), uint64(0), uint64(8), uint32(1))
		}
		poll(0)
		run(5, 2, 8, int32(5), uint64(base+1024), uint64(8))
		poll(1)
		poll(0)
		run(5, 1, 8, int32(5), uint64(base+1024), uint64(8))
		if binary.LittleEndian.Uint64(user[1024:]) != 2 {
			t.Fatal("eventfd lost counter")
		}
		poll(0)
		run(5, 4, 0, int32(4))
		run(5, 4, 0, int32(5))
	}
	// Resolve a regular file, then enumerate the same directory through F26.
	run(5, 25, 0, int32(-100), uint64(base), uint32(4), uint32(0))
	copy(user[512:], "/usr/local/nginx/conf\x00")
	run(5, 3, 4, int32(-100), uint64(base+512), uint64(0), uint32(0), uint64(0))
	for i, name := range []string{".", "..", "nginx.conf"} {
		run(5, 26, uint64((20+len(name)+7)&^7), int32(4), uint64(base+768), uint32(128), uint32(1))
		if string(user[787:787+len(name)]) != name || user[787+len(name)] != 0 {
			t.Fatal("directory entry", i)
		}
	}
	run(5, 26, 0, int32(4), uint64(base+768), uint32(128), uint32(1))
	run(5, 4, 0, int32(4))
	// A positioned F12 transfer preserves the shared offset (already
	// at EOF), advances only its explicit cursor and uses the socket peer.
	run(9, 2, 0, int32(1), uint32(1), int32(0), uint64(base+500))
	binary.LittleEndian.PutUint64(user[1024:], 2)
	run(5, 12, 5, int32(3), uint64(base+1024), int32(4), uint64(0), uint64(5), uint32(0), uint32(0))
	run(5, 1, 5, int32(5), uint64(base+2000), uint64(5))
	if binary.LittleEndian.Uint64(user[1024:]) != 7 || string(user[2000:2005]) != string(contents[2:7]) {
		t.Fatal("transfer range")
	}
	run(5, 12, 0, int32(3), uint64(0), int32(4), uint64(0), uint64(5), uint32(0), uint32(0))
	run(5, 4, 0, int32(4))
	run(5, 4, 0, int32(5))
	run(5, 4, 0, int32(3))
	// One real Unix socket pair and one pipe. Pass the pipe's read side
	// through SCM_RIGHTS, close the original, then consume through the alias.
	run(9, 2, 0, int32(1), uint32(1), int32(0), uint64(base+500))
	run(8, 1, 0, uint64(base+508), uint32(0))
	for i := 0; i < 4; i++ {
		if binary.LittleEndian.Uint32(user[500+4*i:]) != uint32(i+3) {
			t.Fatal("descriptor", i)
		}
	}
	put := func(off int, x uint64) { binary.LittleEndian.PutUint64(user[off:], x) }
	clear(user[512+4 : 1200])
	put(616, base+700)
	put(624, 1)
	put(632, base+740)
	put(640, 24)
	put(700, base+900)
	put(708, 1)
	put(740, 20)
	put(748, 0x100000001)
	put(756, 5)
	user[900] = 0x42
	run(9, 11, 1, int32(3), uint64(base+600), uint32(0), uint32(0))
	run(5, 4, 0, int32(5))
	run(8, 10, 5, uint32(0), uint32(0))
	clear(user[740:901])
	run(9, 11, 1, int32(4), uint64(base+600), uint32(0x40000000), uint32(1))
	if binary.LittleEndian.Uint32(user[756:]) != 7 || user[900] != 0x42 {
		t.Fatal("transferred fd", user[740:764], user[900])
	}
	run(5, 14, 1, int32(7), uint32(1), uint64(0))
	run(5, 2, 1, int32(6), uint64(base+900), uint64(1))
	run(5, 1, 1, int32(7), uint64(base+901), uint64(1))
	if user[901] != 0x42 {
		t.Fatal("pipe data")
	}
	// Empty packets remain distinct from EOF. MSG_TRUNC may report
	// the original message size but cannot overwrite the next byte.
	run(9, 2, 0, int32(1), uint32(2), int32(0), uint64(base+1100))
	left := int32(binary.LittleEndian.Uint32(user[1100:]))
	right := int32(binary.LittleEndian.Uint32(user[1104:]))
	put(1200, 4)
	run(9, 8, 0, right, int32(1), int32(3), uint64(base+1216), uint64(base+1200), uint32(1))
	if binary.LittleEndian.Uint32(user[1216:]) != 2 {
		t.Fatal("wrong socket type")
	}
	copy(user[1400:], "abcdef")
	for _, n := range []uint64{0, 6} {
		run(9, 9, n, left, uint64(base+1400), n, uint32(0), uint64(0), uint32(0))
	}
	for _, flags := range []uint32{2, 0} {
		run(9, 10, 0, right, uint64(base+1500), uint64(3), flags, uint64(0), uint64(0))
	}
	for _, flags := range []uint32{34, 32} {
		copy(user[1500:], "!!!!")
		run(9, 10, 6, right, uint64(base+1500), uint64(3), flags, uint64(0), uint64(0))
		if string(user[1500:1504]) != "abc!" {
			t.Fatal("wrong truncation boundary")
		}
	}
	HostGate(1, 9, 16, 0, 0, 0, 0)
}
