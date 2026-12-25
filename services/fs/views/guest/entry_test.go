//go:build !glendaguest

package guest

import (
	"bytes"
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
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		calls++
		if h == 0 && op == 20 && a == 4 {
			return 2
		}
		if h == 13 && op == 14 && a == 14 {
			return network
		}
		if h == 8 && op == 18 && a == 3 {
			clear(p[7:19])
			p[8], p[9], p[14] = pid, 5, 1000
			return 2
		}
		t.Fatalf("unexpected grant %d/%d/%d", h, op, a)
		return invalid
	}
	defer func() { HostGate = nil }()
	for _, arch := range []uint64{62, 183, 243} {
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
