//go:build !glendaguest

package guest

import (
	"bytes"
	"runtime"
	"testing"
	"unsafe"
)

func TestCPUWindows(t *testing.T) {
	var p page
	var buf [8192]byte
	var pin runtime.Pinner
	pin.Pin(&p)
	pin.Pin(&buf)
	defer pin.Unpin()
	p[0], p[1], p[2], p[3], p[21] = 1, 258, uint64(uintptr(unsafe.Pointer(&buf[0]))), 8192, 1
	full := true
	bad := 0
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if h != 0 || op != 20 {
			t.Fatal("unrelated request")
		}
		if a == 9 {
			clear(buf[:48])
			return 48
		}
		if a != 12 {
			t.Fatal("wrong CPU query")
		}
		p[8], p[9], p[10], p[11] = 100000000000000, 200000000000000, 300000000000000, 4
		p[12], p[13] = 256, 256
		switch bad {
		case 1:
			return 0
		case 2:
			p[13] = 257
		case 3:
			p[12] -= b
		case 4:
			p[8] = ^uint64(0)
		case 5:
			return 256
		case 6:
			p[12] = 0
		}
		if !full {
			p[12] = 6
			return [...]uint64{255, 62, 63, 64, 0, 65}[b]
		}
		return b
	}
	defer func() { HostGate = nil }()
	read := func(id, off, count uint64) uint64 {
		p[4], p[5], p[6], p[7] = id, off, count, 0
		return Entry(viewsRead, uint64(uintptr(unsafe.Pointer(&p))))
	}
	for _, id := range []uint64{procCPU, procStat, sysOnline} {
		var all []byte
		for {
			n := read(id, uint64(len(all)), 191)
			if n > 191 || len(all) > 32000 {
				t.Fatalf("id=%d size=%d", id, n)
			}
			if n == 0 {
				break
			}
			all = append(all, buf[:n]...)
		}
		switch id {
		case procCPU:
			if len(all) <= 8192 || bytes.Count(all, []byte("processor\t: ")) != 256 {
				t.Fatal("short cpuinfo")
			}
		case procStat:
			if len(all) <= 8192 || bytes.Count(all, []byte("\ncpu")) != 256 || !bytes.Contains(all, []byte("ctxt 1024\n")) {
				t.Fatal("short stat")
			}
		case sysOnline:
			if string(all) != "0-255\n" {
				t.Fatal(string(all))
			}
		}
	}
	full = false
	if n := read(sysOnline, 2, 9); n != 9 || string(buf[:n]) != "62-65,255" {
		t.Fatal("sparse CPU list", n)
	}
	full = true
	for bad = 1; bad <= 6; bad++ {
		if n := read(procStat, 0, 8192); n != ioError {
			t.Fatalf("accepted malformed CPU sample %d, got %d", bad, n)
		}
	}
}
