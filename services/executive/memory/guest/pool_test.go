package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestPool(t *testing.T) {
	m, p := new(pool), &control{epoch: 1, n: capacity, base: 0x100000, size: capacity * page}
	if m.apply(1, p) != 0 || m.apply(1, p) != busy {
		t.Fatal("pool admission")
	}
	p.n = batch
	for start := uint64(0); start < capacity; start += batch {
		if m.apply(2, p) != 0 || p.free != capacity-start-batch {
			t.Fatal("reservation")
		}
		for i, k := range p.data {
			if k != (1<<16 | start + uint64(i)) {
				t.Fatal("sequence", k)
			}
		}
	}
	if m.apply(2, p) != noMemory {
		t.Fatal("overcommit")
	}
	p.epoch++
	if m.apply(3, p) != stale {
		t.Fatal("wrong pool")
	}
	p.epoch--
	tail := p.data[batch-1]
	p.data[batch-1] = p.data[0]
	if m.apply(3, p) != stale || m.available != 0 {
		t.Fatal("duplicate return")
	}
	p.data[batch-1] = tail
	if m.apply(3, p) != 0 || m.apply(3, p) != stale || m.available != batch {
		t.Fatal("reclaim")
	}
	old := *p
	if m.apply(2, p) != 0 || m.apply(3, &old) != stale {
		t.Fatal("stale ABA return")
	}
	if m.apply(3, p) != 0 || m.apply(4, p) != capacity || p.free != batch {
		t.Fatal("accounting")
	}
}

func TestAdmission(t *testing.T) {
	m := new(pool)
	for _, p := range []control{
		{}, {epoch: 1, n: 1, base: 4097, size: page},
		{epoch: 1, n: capacity + 1, base: page, size: (capacity + 1) * page},
		{epoch: 1, n: 1, base: ^uint64(page - 1), size: page},
	} {
		if m.apply(1, &p) != invalid || m.count != 0 {
			t.Fatal("malformed pool")
		}
	}
}

func BenchmarkPageLease(b *testing.B) {
	m, p := new(pool), &control{epoch: 1, n: capacity, base: 0x100000, size: capacity * page}
	if m.apply(1, p) != 0 {
		b.Fatal("admission")
	}
	p.n = batch
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if m.apply(2, p) != 0 || m.apply(3, p) != 0 {
			b.Fatal("lease")
		}
	}
}

func TestWidePool(t *testing.T) {
	store := new(metadata)
	defer runtime.KeepAlive(store)
	p := &control{epoch: 1, n: wideCapacity, base: 1 << 33, size: wideCapacity * page,
		storage: uint64(uintptr(unsafe.Pointer(store))), storageBytes: metadataBytes}
	if unsafe.Sizeof(*store) > metadataBytes || unsafe.Offsetof(p.storage) != 73*8 {
		t.Fatal("metadata ABI")
	}
	m := new(pool)
	p.storageBytes--
	if m.apply(1, p) != invalid {
		t.Fatal("undersized metadata")
	}
	p.storageBytes++
	if m.apply(1, p) != 0 {
		t.Fatal("large admission")
	}
	p.n = batch
	for i := uint64(0); i < wideCapacity; i += batch {
		if m.apply(2, p) != 0 || p.data[0] != 1<<wideBits|i {
			t.Fatal("large lease", i)
		}
	}
	old := *p
	p.data[batch-1] = p.data[0]
	if m.apply(3, p) != stale || m.available != 0 {
		t.Fatal("duplicate return")
	}
	if m.apply(3, &old) != 0 || m.apply(2, p) != 0 || p.data[0] != 3<<wideBits|(wideCapacity-1) || m.apply(3, &old) != stale {
		t.Fatal("wide generation")
	}
	if m.apply(3, p) != 0 {
		t.Fatal("release")
	}
	store.generation[wideCapacity-batch] = (^uint64(0) >> wideBits) - 1
	if m.apply(2, p) != overflow || m.available != batch {
		t.Fatal("wrapped generation")
	}
}
