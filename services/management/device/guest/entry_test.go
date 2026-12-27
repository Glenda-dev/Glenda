package guest

import (
	"testing"
	"unsafe"
)

const (
	modernMMIO = 2<<32 | 1
	modernPCI  = 2<<32 | 2
	blk        = 2<<32 | 3<<8 | 6
	net        = 1<<32 | 3<<8 | 19
	roles      = 1<<6 | 1<<19
)

func (p *page) call(op, epoch, b, c, d uint64) uint64 {
	p.header[4], p.header[5], p.header[6], p.header[7] = epoch, b, c, d
	return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
}

func TestRegistry(t *testing.T) {
	if unsafe.Offsetof(page{}.rows) != 64*8 || unsafe.Sizeof(page{}) > 4096 {
		t.Fatal("control page layout")
	}
	for _, bus := range []uint64{modernMMIO, modernPCI} {
		p := page{rows: [64]uint64{2, blk, net}}
		p.header[1] = 0xfeed // no machine-specific lookup
		if p.call(1, 1, roles, 0, 0) != 0 {
			t.Fatal("register")
		}
		for _, bad := range [][3]uint64{
			{0, bus, 2}, {7, bus, 0}, {7, bus, 65538}, {7, bus, 4}, {7, 1<<32 | 1, 2},
			{7, 2<<32 | 3, 2}, {7, 2<<32 | 0x74726976, 2},
		} {
			if p.call(2, 1, bad[0], bad[1], bad[2]) != noDevice || p.call(4, 1, 0, 0, 0) != 0 {
				t.Fatal("accepted", bad)
			}
		}
		if p.call(2, 1, 1001, bus, 2) != 6 || p.call(2, 1, 1001, bus, 1) != busy || p.call(2, 1, 1002, bus, 2) != busy ||
			p.call(2, 1, 1010, bus, 1) != 19 || p.call(4, 1, 0, 0, 0) != roles {
			t.Fatal("exclusive claims")
		}
		if p.call(3, 1, 0, 0, 0) != 0 || p.owner != [64]uint64{} || p.call(1, 1, roles, 0, 0) != stale ||
			p.call(1, 2, roles, 0, 0) != 0 || p.call(2, 1, 1001, bus, 2) != stale || p.call(2, 2, 1001, bus, 2) != 6 {
			t.Fatal("reset and rebind")
		}
	}
}

func TestCatalogRejectsMalformed(t *testing.T) {
	for _, rows := range [][64]uint64{{}, {64}, {1, blk}, {2, blk, blk}, {2, blk, net &^ 63}, {2, blk, net | 1<<24}, {2, blk, net | 1<<63}, {2, blk, net &^ 0x300}, {2, blk, net & 0xffff}} {
		p := page{rows: rows}
		if p.call(1, 1, roles, 0, 0) != noDevice || p.roles != 0 || p.epoch != 0 {
			t.Fatal("catalog accepted", rows)
		}
	}
}

func TestProductPriorityAndConflict(t *testing.T) {
	const specialized = 2<<32 | 3<<16 | 2<<8 | 19
	for _, rows := range [][64]uint64{{2, blk, specialized}, {2, specialized, blk}} {
		p := page{rows: rows}
		if p.call(1, 1, roles, 0, 0) != 0 || p.call(2, 1, 71, modernPCI, 2) != 19 ||
			p.call(2, 1, 72, modernPCI, 2) != 6 || p.call(2, 1, 73, modernPCI, 2) != busy {
			t.Fatal("multiple instances")
		}
	}
	p := page{rows: [64]uint64{2, blk, 2<<32 | 2<<8 | 19}}
	if p.call(1, 1, roles, 0, 0) != 0 || p.call(2, 1, 71, modernPCI, 2) != busy || p.bound != 0 {
		t.Fatal("ambiguous match")
	}
}

func TestFailedRepublishPreservesBindings(t *testing.T) {
	p := page{rows: [64]uint64{2, blk, net}}
	if p.call(1, 1, roles, 0, 0) != 0 || p.call(2, 1, 1, modernMMIO, 2) != 6 {
		t.Fatal("initial publish")
	}
	p.rows = [64]uint64{^uint64(0)}
	if p.call(1, 2, roles, 0, 0) != busy || p.call(2, 1, 2, modernPCI, 1) != 19 ||
		p.call(3, 1, 0, 0, 0) != 0 || p.owner != [64]uint64{} {
		t.Fatal("proposal changed live registry")
	}
}

func BenchmarkDiscoverBindRetire(b *testing.B) {
	p := page{rows: [64]uint64{2, blk, net}}
	b.ReportAllocs()
	for i := 0; i < b.N; i++ {
		epoch := uint64(i + 1)
		if p.call(1, epoch, roles, 0, 0) != 0 ||
			p.call(2, epoch, 71, modernPCI, 2) != 6 ||
			p.call(2, epoch, 72, modernMMIO, 1) != 19 ||
			p.call(3, epoch, 0, 0, 0) != 0 {
			b.Fatal("registry lifecycle")
		}
	}
}
