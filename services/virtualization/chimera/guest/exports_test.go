package guest

import (
	"runtime"
	"testing"
)

func TestExportSelectionIsolationAndBackpressure(t *testing.T) {
	old := HostGate
	defer func() { HostGate = old }()
	var m vm
	plan := []uint64{12, 0, 7, 101, 102, 103}
	if m.installExports(plan) {
		t.Fatal("Linux monitor advertised an export")
	}
	m.kh.backend = 1
	m.gate = 1
	if m.installExports(plan) {
		t.Fatal("unsigned exports")
	}
	m.kh.offered = khFeatures | khCatalog | khTunnel | khTyped
	for i, wrong := range map[int]uint64{1: 1, 2: 0, 3: 102, 4: 0, 5: 1 << 56} {
		q := append([]uint64(nil), plan...)
		q[i] = wrong
		if m.installExports(q) || m.devices[tunnel].binding != 0 {
			t.Fatal("partial install", q)
		}
	}
	if !m.installExports(plan) || m.installExports(plan) {
		t.Fatal("install once")
	}
	m.kh.accepted = true
	m.kh.selected = khFeatures
	var out [48]byte
	if m.notifyDevice(4, 101, 0, 1) != -1 || m.deviceCommand(3, 1, 5, 102, 0, 0, 0, 0, out[:]) != -1 {
		t.Fatal("unselected channel")
	}
	m.kh.selected = m.kh.offered
	for i := tunnel; i <= agent; i++ {
		base := uint64(dataBase + 3*dataExtent + (i-tunnel)*channelExtent)
		if !m.allowed(i, base, channelExtent) || m.allowed(i, base+1, channelExtent) || m.allowed(i, base-1, 1) {
			t.Fatal("cross aperture")
		}
		var result [48]byte
		id := uint64(i + 1)
		if m.deviceNext(id-1, result[:]) != 0 || le64(result[:]) != id || le64(result[24:]) != 3 || le64(result[40:]) != 0 {
			t.Fatal(result)
		}
		if m.deviceCommand(4, 1, id, plan[i]+1, 0, 0, 0, 0, result[:]) != -4 || m.deviceCommand(4, 1, id, plan[i], versionOne, 0, 0, 0, result[:]) != -1 {
			t.Fatal("wrong epoch or VirtIO features")
		}
	}
	// Use RAM backed exclusively by this test. Access is limited to the
	// selected transfer buffer. Selection tests above check pool boundaries.
	data := make([]byte, 8192)
	m.ram = pointer(t, data)
	chain = descriptorChain{count: 1, bytes: 4224}
	chain.segments[0] = segment{ramBase, 4224, true}
	calls := 0
	HostGate = func(_, _, op, a, n, key, _ uint64) uint64 {
		calls++
		if op != 11 || key != 102<<8|5 || n != 4224 {
			t.Fatalf("gate %d %d %d", op, key, n)
		}
		if calls == 1 {
			return 0
		}
		b := HostBuffer(a, n)
		b[0] = 0x5a
		return 64
	}
	if _, done, ok := m.channelRequest(files, 0); !ok || done || data[0] != 0 {
		t.Fatal("lost backpressure")
	}
	if n, done, ok := m.channelRequest(files, 0); !ok || !done || n != 64 || data[0] != 0x5a {
		t.Fatal("lost frame")
	}
	chain.bytes = 4223
	if _, _, ok := m.channelRequest(files, 0); ok || calls != 2 {
		t.Fatal("short chain")
	}
	chain.bytes = 4224
	chain.segments[0].write = false
	if _, _, ok := m.channelRequest(files, 0); ok || calls != 2 {
		t.Fatal("wrong direction")
	}
	runtime.KeepAlive(data)
}

func TestNegotiatedKHIResources(t *testing.T) {
	var request, reply [64]byte
	for _, allowed := range []uint64{15, 31, 95, 159, 223} {
		for _, choice := range []uint64{0, 14, 15, 31, 47, 95, 159, 223, 271} {
			var m vm
			m.kh.offered = allowed
			words(request[:], 1, 1, khInstance, khGen)
			store64(request[32:], choice)
			status := m.control(request, reply[16:])
			valid := choice&15 == 15 && choice&^allowed == 0
			if m.kh.accepted != valid || (status == 0) != valid {
				t.Fatalf("offer=%d choice=%d result=%d", allowed, choice, status)
			}
			if valid && (m.kh.selected != choice || m.selected(tunnel) != (choice&64 != 0) ||
				m.selected(files) != (choice&128 != 0) || m.selected(agent) != (choice&128 != 0)) {
				t.Fatal("unnegotiated device access")
			}
		}
	}
}
