//go:build !glendaguest

package guest

import (
	"testing"
	"unsafe"

	budget "glenda/services/executive/domain/guest"
	view "glenda/services/executive/partition/guest"
	refs "glenda/services/executive/resource/guest"
	dev "glenda/services/management/device/guest"
)

type host struct {
	banks            [25][512]uint64
	failRole, failOp uint64
}

func setup(t testing.TB, isa uint64) *host {
	h := new(host)
	for i := range h.banks {
		h.banks[i][0], h.banks[i][1] = 1, isa
	}
	HostGate = h.nested
	t.Cleanup(func() { HostGate = nil })
	return h
}

func (h *host) nested(gate, role, op, a, b, c, d uint64) uint64 {
	if gate != 1 {
		panic("invalid gate")
	}
	if role == h.failRole && op == h.failOp {
		return denied
	}
	var entry func(uint64, uint64) uint64
	switch role {
	case device:
		if op == 1 {
			row := &h.banks[device]
			row[64], row[65], row[66] = 2, 2<<32|3<<8|block, 1<<32|3<<8|net
		}
		entry = dev.Entry
	case partition:
		entry = view.Entry
	case resource:
		entry = refs.Entry
	case domain:
		entry = budget.Entry
	default:
		panic("unauthorized edge")
	}
	p := &h.banks[role]
	p[4], p[5], p[6], p[7] = a, b, c, d
	r := entry(op, uint64(uintptr(unsafe.Pointer(p))))
	copy(h.banks[17][7:19], p[7:19])
	return r
}

func (h *host) invoke(op, a, b, c, d uint64) uint64 {
	p := &h.banks[17]
	p[4], p[5], p[6], p[7] = a, b, c, d
	return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
}

const (
	identity = 2<<32 | 1
	blockID  = 1
	netID    = 2
)

func TestSupervise(t *testing.T) {
	for _, isa := range []uint64{62, 183, 243, 258} {
		h := setup(t, isa)
		start := func() uint64 { return h.invoke(1, required, arena, 10000000, 73) }
		e := start()
		if e != 1 || start() != busy || h.invoke(5, e, 0, 0, 0) != 0 {
			t.Fatal("exclusive boot")
		}
		if h.invoke(3, e, 256<<20, 2, 0) != denied {
			t.Fatal("root visible before bind")
		}
		if h.invoke(2, e, blockID, identity, 2) != block || h.invoke(2, e, blockID, identity, 2) != busy {
			t.Fatal("block binding")
		}
		if h.invoke(3, e, 256<<20, 2, 0) != denied {
			t.Fatal("missing network")
		}
		if h.invoke(2, e, netID, identity, 1) != net {
			t.Fatal("network binding")
		}
		if h.invoke(3, e, 256<<20, 3, 0) != invalid || h.invoke(3, e, 0, 2, 0) != invalid {
			t.Fatal("bad mount")
		}
		if h.invoke(3, e, 256<<20, 2, 0) != 0 || h.invoke(5, e, 0, 0, 0) != 1 || h.invoke(3, e, 256<<20, 2, 0) != busy {
			t.Fatal("publish")
		}
		if h.nested(1, resource, 4, e, 73, e<<10|persona<<5|vfs, persona) != 1<<3|1<<19 {
			t.Fatal("persona rights")
		}
		h.failRole, h.failOp = device, 3
		if h.invoke(4, e, 0, 0, 0) != denied || h.invoke(3, e, 256<<20, 2, 0) != busy {
			t.Fatal("republished during stop")
		}
		h.failRole, h.failOp = resource, 6
		if h.invoke(4, e, 0, 0, 0) != denied || h.nested(1, domain, 5, e, 0, 0, 0) != 0 || h.banks[17][8] != arena {
			t.Fatal("failed teardown must stay charged")
		}
		h.failRole = 0
		if h.invoke(4, e, 0, 0, 0) != 0 || h.nested(1, resource, 4, e, 73, e<<10|5<<5|block, 5) != stale {
			t.Fatal("revoke")
		}
		if start() != e+1 || h.invoke(4, e, 0, 0, 0) != stale || h.invoke(4, e+1, 0, 0, 0) != 0 {
			t.Fatal("generation reuse")
		}
	}
}

func TestRollback(t *testing.T) {
	h := setup(t, 243)
	if h.invoke(1, required&^(1<<net), arena, 1, 1) != invalid || h.invoke(1, required, arena-1, 1, 1) != ^uint64(121) {
		t.Fatal("admission")
	}
	h.failRole, h.failOp = device, 1
	if h.invoke(1, required, arena, 1, 1) != denied {
		t.Fatal("registration failure")
	}
	h.failRole = 0
	e := h.invoke(1, required, arena, 1, 1)
	if e != 3 {
		t.Fatal("rollback failed", int64(e))
	}
	h.failRole, h.failOp = partition, 2
	if h.invoke(2, e, blockID, identity, 2) != denied || h.nested(1, resource, 4, e, 1, e<<10|5<<5|block, 5) != stale {
		t.Fatal("failed import leaked authority")
	}
	if h.invoke(4, e, 0, 0, 0) != 0 {
		t.Fatal("abort before mount")
	}
}

func TestPublishedEdges(t *testing.T) {
	h := setup(t, 183)
	var cache [25][25]uint64
	check := func(count uint64) {
		t.Helper()
		p := &h.banks[17]
		if p[64] != count {
			t.Fatalf("count %d, want %d", p[64], count)
		}
		for i := uint64(0); i < count; i++ {
			caller, callee, mask := p[65+i*3], p[66+i*3], p[67+i*3]
			if caller == 0 || callee == 0 || mask == 0 || mask&1 != 0 || cache[caller][callee] != 0 {
				t.Fatal("invalid edge", caller, callee, mask)
			}
			cache[caller][callee] = mask
		}
	}
	if h.invoke(1, required|1<<12, arena, 1, 1) != invalid {
		t.Fatal("partial wait chain")
	}
	e := h.invoke(1, required|waitRoles, arena, 1, 1)
	check(5)
	if cache[4][3] != (2<<20)-2 || cache[17][resource] != 0x7e {
		t.Fatal("bootstrap")
	}
	h.invoke(2, e, blockID, identity, 2)
	check(1)
	h.invoke(2, e, netID, identity, 1)
	check(1)
	if cache[5][6] != 0x70 || cache[15][19] != 0x2e || cache[16][4] != 0 {
		t.Fatal("device permissions")
	}
	h.invoke(3, e, 256<<20, 2, 0)
	check(20)
	if cache[9][11] != 0x7fe || cache[9][24] != 0x1e || cache[24][8] != 1<<18|1<<26 || cache[24][13] != 1<<14 {
		t.Fatal("view permissions")
	}
	if cache[12][9] != 1<<21 || cache[12][14] != 0x1e || cache[12][21] != 0x3e || cache[16][12] != 0x3e {
		t.Fatal("wait permissions")
	}
	// Only UnixFiles can dispatch SIGIO (20) and check signalfd (21).
	// The Linux persona controls the signalfd description through op 59.
	const filesFromLinux = 1<<63 - 2
	const processFromFiles = 1<<17 | 1<<18 | 1<<20 | 1<<21
	const processFromLinux = 1<<20 - 2 | 1<<22 | 1<<23 | 1<<24 | 1<<25 | 1<<27
	if cache[16][13] != (1<<21-2|1<<23) || cache[16][9] != filesFromLinux || cache[9][8] != processFromFiles || cache[16][8] != processFromLinux {
		t.Fatalf("file and process permissions: linux/files=%#x files/process=%#x linux/process=%#x",
			cache[16][9], cache[9][8], cache[16][8])
	}
	if cache[10][7] != 0x1c || cache[16][4] != 1<<3|1<<19 || cache[16][6] != 0 {
		t.Fatal("linux permissions")
	}
	h.invoke(4, e, 0, 0, 0)
	check(0)
}

// BenchmarkBootPolicy includes five entries into the supervisor and all
// nested control calls, using a serialized host gateway without device I/O.
func BenchmarkBootPolicy(b *testing.B) {
	h := setup(b, 243)
	b.ReportAllocs()
	for b.Loop() {
		e := h.invoke(1, required, arena, 10000000, 73)
		if int64(e) <= 0 || h.invoke(2, e, blockID, identity, 2) != block ||
			h.invoke(2, e, netID, identity, 1) != net ||
			h.invoke(3, e, 256<<20, 2, 0) != 0 || h.invoke(4, e, 0, 0, 0) != 0 {
			b.Fatal("boot")
		}
	}
}

func TestExpandedArena(t *testing.T) {
	for _, volume := range []uint64{512 << 20, 1 << 30, 2 << 30, 4 << 30, 6 << 30, 8 << 30} {
		h := setup(t, 243)
		charge := volume + (320 << 20) + (2 << 30)
		p := &h.banks[17]
		p[28], p[29] = charge-1, volume
		if h.invoke(1, required, charge, 1, 1) != invalid {
			t.Fatal("misaligned arena")
		}
		p[28] = charge
		if h.invoke(1, required, charge-1, 1, 1) != ^uint64(121) {
			t.Fatal("unfunded arena")
		}
		e := h.invoke(1, required, charge, 1, 1)
		if e != 2 || h.nested(1, domain, 5, e, 0, 0, 0) != 0 || p[8] != charge {
			t.Fatal("arena accounting")
		}
		if h.invoke(2, e, blockID, identity, 2) != block || h.invoke(2, e, netID, identity, 1) != net {
			t.Fatal("device admission")
		}
		if h.invoke(3, e, 256<<20, 2, 0) != invalid || h.invoke(3, e, volume, 2, 0) != 0 || h.invoke(4, e, 0, 0, 0) != 0 {
			t.Fatal("volume binding")
		}
	}
}
