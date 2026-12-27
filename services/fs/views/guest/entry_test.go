//go:build !glendaguest

package guest

import (
	"bytes"
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

func TestSnapshots(t *testing.T) {
	var p page
	var buf [8192]byte
	var pin runtime.Pinner
	pin.Pin(&p)
	pin.Pin(&buf)
	defer pin.Unpin()
	p[0], p[2], p[3], p[21] = 1, uint64(uintptr(unsafe.Pointer(&buf[0]))), 8192, 1
	addr := uint64(uintptr(unsafe.Pointer(&p)))
	invoke := func(op, node, off, n, length uint64) uint64 {
		p[4], p[5], p[6], p[7] = node, off, n, length
		return Entry(op, addr)
	}
	var calls uint64
	network := uint64(144)
	pid := uint64(77)
	named := false
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		calls++
		if h == 0 && op == 20 && a == 11 {
			for i := 0; i < 16; i++ {
				buf[i] = byte(255 - i)
			}
			buf[6], buf[8] = 0x49, 0xb7
			return 16
		}
		if h == 0 && op == 20 && a == 9 {
			for j := 0; j < 6; j++ {
				binary.LittleEndian.PutUint64(buf[8*j:], uint64(j+257))
			}
			return 48
		}
		if h == 0 && op == 20 && a == 12 {
			p[12], p[13] = 2, 5
			p[8], p[9], p[10], p[11] = 1+b, 5+b, 10+b, 100+b
			return 1 + 3*b
		}
		if h == 13 && op == 14 && a == 14 {
			return network
		}
		if h == 8 && op == 18 && a == 3 {
			clear(p[7:19])
			p[8], p[9], p[14] = pid, 5, 1000
			if named {
				p[17] = 2
			}
			return 2
		}
		if h == 8 && op == 26 && a == 3 && b == pid && named {
			clear(p[7:19])
			p[8], p[9] = 0x6867666564636261, 0x6f6e6d6c6b6a69
			return 0
		}
		t.Fatalf("unexpected grant %d/%d/%d", h, op, a)
		return invalid
	}
	defer func() { HostGate = nil }()
	if invoke(viewsRead, procBootID, 0, 8192, 0) != 37 || string(buf[:37]) != "fffefdfc-fbfa-49f8-b7f6-f5f4f3f2f1f0\n" {
		t.Fatal("boot ID", string(buf[:37]))
	}
	if invoke(viewsRead, procBootID, 8, 5, 0) != 5 || string(buf[:5]) != "-fbfa" {
		t.Fatal("boot ID slice")
	}
	nstat := invoke(viewsRead, procStat, 0, 8192, 0)
	if int64(nstat) < 0 || string(buf[:nstat]) != "cpu  3 0 11 21 0 0 0 0 0 0\ncpu1 1 0 5 10 0 0 0 0 0 0\ncpu4 2 0 6 11 0 0 0 0 0 0\nintr 260\nctxt 201\nbtime 262\n" {
		t.Fatal("processor accounting", nstat)
	}
	for _, arch := range []uint64{62, 183, 243, 258} {
		p[1] = arch
		n := invoke(viewsRead, procCPU, 0, 8192, 0)
		if n > 8192 || bytes.Count(buf[:n], []byte("processor")) != 2 || bytes.Contains(buf[:n], []byte("riscv64")) != (arch == 243) || bytes.Contains(buf[:n], []byte("x86_64")) != (arch == 62) {
			t.Fatal("processor snapshot", arch, n)
		}
	}
	calls = 0
	for _, node := range []uint64{sysTXBytes, procNetRoute, procNetDev, procARP} {
		before := calls
		if int64(invoke(viewsRead, node, 0, 8192, 0)) <= 0 || calls-before != 1 {
			t.Fatal("network call count", node, calls-before)
		}
	}
	network = 143
	if invoke(viewsRead, procNetDev, 0, 100, 0) != ioError {
		t.Fatal("short network record")
	}
	network = ^uint64(12)
	if invoke(viewsRead, sysMAC, 0, 100, 0) != network {
		t.Fatal("network error lost")
	}
	p[18] = pid
	copy(buf[4096:], "shell")
	n := invoke(viewsRead, procStatus|3<<16, 0, 8192, 5)
	if n > 8192 || !bytes.Contains(buf[:n], []byte("Name:\tshell\nState:\tT (stopped)")) {
		t.Fatal("status", n)
	}
	p[18] = pid
	if invoke(viewsRead, procTaskComm|3<<16, 0, 8192, 5) != 6 || string(buf[:6]) != "shell\n" {
		t.Fatal("exec comm")
	}
	named = true
	p[18] = pid
	if invoke(viewsRead, procTaskComm|3<<16, 7, 9, 5) != 9 || string(buf[:9]) != "hijklmno\n" {
		t.Fatal("renamed partial comm")
	}
	p[18] = pid
	n = invoke(viewsRead, procTaskStat|3<<16, 0, 8192, 5)
	if n > 8192 || !bytes.HasPrefix(buf[:n], []byte("77 (abcdefghijklmno) T 5 ")) {
		t.Fatal("renaming corrupted process snapshot")
	}
	named = false
	p[18] = pid
	pid++
	if invoke(viewsRead, procTaskEnv|3<<16, 0, 8192, 10) != noEntry {
		t.Fatal("slot reuse")
	}
	p[18], p[17] = pid, 17|uint64(24)<<25
	copy(buf[4096:], "/alias")
	n = invoke(viewsMounts, procTaskInfo|3<<16, 0, 8192, 6)
	if n > 8192 || !bytes.Contains(buf[:n], []byte("/alias ro - ext4 /dev/vda ro")) || !bytes.Contains(buf[:n], []byte("/run rw,noexec")) || bytes.Contains(buf[:n], []byte("/proc")) {
		t.Fatal("mount snapshot", n)
	}
	p[28] = 1000
	if invoke(viewsWrite, procHotplug, 1, 0, 0) != ^uint64(0) || invoke(viewsLabel, 0, 1, 1, 0) != ^uint64(0) {
		t.Fatal("unprivileged control")
	}
	p[28] = 0
	copy(buf[:], "node\n")
	if invoke(viewsWrite, procHost, 5, 0, 0) != 5 || invoke(viewsLabel, 0, 0, 0, 0) != 4 || string(buf[:4]) != "node" {
		t.Fatal("label control")
	}
	if invoke(viewsRead, procHost, 2, 2, 0) != 2 || string(buf[:2]) != "de" || invoke(viewsRead, procHost, ^uint64(0), 10, 0) != 0 {
		t.Fatal("partial read")
	}
	if invoke(viewsRead, procCPU, 0, 8193, 0) != fault || invoke(viewsRead, procStatus|65<<16, 0, 8, 0) != invalid {
		t.Fatal("input bounds")
	}
}
