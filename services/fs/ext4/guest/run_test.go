package guest

import (
	"bytes"
	"testing"
	"unsafe"
)

const testInode = 37 * block

// Two groups share block and inode maps in group zero. Make exactly
// the listed blocks available, leaving the journal and backup occupied.
func runDisk(free ...uint64) (region, []byte, []byte) {
	last := uint64(38)
	for _, n := range free {
		if n >= last {
			last = n + 1
		}
	}
	data := make([]byte, last*block)
	marks := make([]byte, blocks/8)
	d := region{base: unsafe.Pointer(&data[0]), marks: unsafe.Pointer(&marks[0]), count: new(uint64)}
	d.set16(1024+206, blocks/2048-1)
	d.set32(1024+12, uint64(len(free)))
	for group := uint64(0); group < 2; group++ {
		g := block + group*64
		meta := d.meta(group)
		d.set32(g, meta+group)
		d.set32(g+4, meta+2+group)
		d.set32(g+8, meta+4+d.ipg()/16*group)
		m := (meta + group) * block
		for k := uint64(0); k < block; k++ {
			d.put(m+k, 255)
		}
		for _, n := range free {
			if n/32768 == group {
				addr := m + n%32768/8
				d.put(addr, d.byteAt(addr)&^(1<<(n%8)))
				d.set16(g+12, d.short(g+12)+1)
				d.put((n+1)*block-1, 0xa5)
			}
		}
		for j := uint64(0); j < 2; j++ {
			sum := d.bitmapChecksum(d.word(g+j*4)*block, 32768)
			d.set16(g+24+2*j, sum)
			d.set16(g+56+2*j, sum>>16)
		}
		d.set16(g+30, uint64(d.descriptorChecksum(group)))
	}
	d.sealSuper()
	d.set16(testInode, regular)
	d.set32(testInode+32, 0x80000)
	d.extentHeader(testInode+40, 4)
	return d, data, marks
}

func TestRunCrossGroupAndPartialWrite(t *testing.T) {
	// The backup and 16 MiB journal precede group one's first data block.
	d, data, marks := runDisk(32766, 32767, 36897, 36898, 36899)
	if !d.allocatorValid() {
		t.Fatal("invalid fixture")
	}
	buf := bytes.Repeat([]byte{0x57}, 6*block)
	src := region{base: unsafe.Pointer(&buf[0])}
	const off = 7
	const written = 5*block - off
	if n := d.write(1, testInode, off, 11, src, uint64(len(buf))); n != written {
		t.Fatalf("partial write %d", n)
	}
	if !d.allocatorValid() || d.size(testInode) != 5*block || d.word(testInode+28) != 40 || d.word(1036) != 0 ||
		d.short(testInode+42) != 2 || d.short(testInode+56) != 2 || d.short(testInode+68) != 3 {
		t.Fatal("group split, checksum or accounting")
	}
	for _, n := range []int{32766, 32767, 36897, 36898, 36899} {
		if marks[n/8]&(1<<(n%8)) == 0 {
			t.Fatalf("unmarked block %d", n)
		}
	}
	if !bytes.Equal(data[32766*block:32766*block+off], make([]byte, off)) ||
		!bytes.Equal(data[32766*block+off:32768*block], buf[:2*block-off]) ||
		!bytes.Equal(data[36897*block:36900*block], buf[:3*block]) {
		t.Fatal("incorrect initialized prefix")
	}
	if n := d.write(1, testInode, 5*block, 12, src, 1); n != noSpace || d.size(testInode) != 5*block {
		t.Fatal("ENOSPC", n)
	}
	if d.truncate(1, testInode, block+1, 13) != 0 || !d.allocatorValid() ||
		d.word(1036) != 3 || d.short(block+64+12) != 3 || d.word(testInode+28) != 16 ||
		d.byteAt(32767*block) != 0x57 || d.byteAt(32767*block+1) != 0 {
		t.Fatal("truncate prefix")
	}
	if d.truncate(1, testInode, 0, 14) != 0 || d.word(1036) != 5 || !d.allocatorValid() {
		t.Fatal("release all")
	}
}

func TestRunStopsAtExistingMapping(t *testing.T) {
	d, _, _ := runDisk(4200, 4201, 4202, 4203, 4204, 4205)
	buf := bytes.Repeat([]byte{0x73}, 5*block)
	src := region{base: unsafe.Pointer(&buf[0])}
	if d.write(1, testInode, 2*block, 1, src, block) != block ||
		d.write(1, testInode, 0, 2, src, 5*block-3) != 5*block-3 ||
		d.extent(1, testInode, 2) != 4200*block || d.word(1036) != 1 ||
		d.byteAt(4205*block-1) != 0 || !d.allocatorValid() {
		t.Fatal("overlap or stale suffix")
	}
}

func TestRunFullRootRollback(t *testing.T) {
	d, data, _ := runDisk(4200, 4202, 4204, 4206, 4208)
	buf := bytes.Repeat([]byte{0x2b}, 6*block)
	src := region{base: unsafe.Pointer(&buf[0])}
	if n := d.write(1, testInode, 0, 1, src, 4*block); n != 4*block {
		t.Fatal(n)
	}
	before := bytes.Clone(data[:38*block])
	if n := d.write(1, testInode, 4*block, 2, src, 2*block); n != noSpace || !bytes.Equal(before, data[:38*block]) || !d.allocatorValid() {
		t.Fatal("speculative data block not rolled back", n)
	}
}

// The fifth extent must reserve its first data block before the leaf.
// Compare all bytes, checksums and dirty blocks to one-block writes.
func TestRunMatchesScalarExpansion(t *testing.T) {
	free := []uint64{4200, 4201, 4204, 4205, 4208, 4210, 4213, 4214, 4215, 4216, 4217, 4218, 4219, 4220}
	a, ad, am := runDisk(free...)
	b, bd, bm := runDisk(free...)
	buf := make([]byte, 12*block+3)
	for j := range buf {
		buf[j] = byte(7*j + j/block)
	}
	if n := a.write(1, testInode, 0, 11, region{base: unsafe.Pointer(&buf[0])}, uint64(len(buf))); n != uint64(len(buf)) {
		t.Fatal(n)
	}
	for off := 0; off < len(buf); off += block {
		take := uint64(min(block, len(buf)-off))
		if got := b.write(1, testInode, uint64(off), 11, region{base: unsafe.Pointer(&buf[off])}, take); got != take {
			t.Fatal(off, got)
		}
	}
	verify := func() {
		t.Helper()
		if !bytes.Equal(ad, bd) || !bytes.Equal(am, bm) || *a.count != *b.count || !a.allocatorValid() || !b.allocatorValid() {
			t.Fatal("batch and scalar metadata, contents or marks differ")
		}
	}
	verify()
	if a.short(testInode+46) != 1 || a.word(testInode+56) != 4214 || a.extent(1, testInode, 12) != 4220*block {
		t.Fatal("leaf allocation order")
	}
	// Stop before the leaf collapses. Both operations must seal the same
	// surviving leaf. A later release leaves its old bytes in free space.
	if a.truncate(1, testInode, 8*block, 17) != 0 {
		t.Fatal("batch truncate")
	}
	for size := 12 * block; size >= 8*block; size -= block {
		if b.truncate(1, testInode, uint64(size), 17) != 0 {
			t.Fatal("scalar truncate")
		}
	}
	verify()
	if a.truncate(1, testInode, 0, 18) != 0 || b.truncate(1, testInode, 0, 18) != 0 {
		t.Fatal("leaf release")
	}
	verify()
}

// Large volumes can have adjacent groups with no backup between them.
// Truncate a single physical extent spanning that boundary. Only group
// descriptors and bitmaps are accessed when no partial block is retained.
func TestReleaseExtentSpanningGroups(t *testing.T) {
	const boundary = 11 * 32768
	var disk [42 * block]byte
	var marks [blocks / 8]byte
	d := region{base: unsafe.Pointer(&disk[0]), marks: unsafe.Pointer(&marks[0]), units: 4 << 18}
	d.set16(testInode, regular)
	d.set32(testInode+32, 0x80000)
	d.set32(testInode+28, 40)
	d.setSize(testInode, 5*block)
	d.extentHeader(testInode+40, 4)
	d.set16(testInode+42, 1)
	d.set16(testInode+56, 5)
	d.set32(testInode+60, boundary-2)
	for group := uint64(10); group <= 11; group++ {
		d.set32(block+64*group, 30+group)
	}
	d.put(41*block-1, 0xc0)
	d.put(41*block, 7)
	if d.truncate(1, testInode, 0, 1) != 0 || d.word(1036) != 5 || d.word(testInode+28) != 0 || d.short(testInode+42) != 0 {
		t.Fatal("bad extent release")
	}
	for group := uint64(10); group <= 11; group++ {
		g := block + 64*group
		m := (30 + group) * block
		if d.short(g+12) != group-8 || !bytes.Equal(disk[m:m+block], make([]byte, block)) ||
			d.bitmapChecksum(m, 32768) != d.short(g+24)|d.short(g+56)<<16 ||
			d.short(g+30) != uint64(d.descriptorChecksum(group)&65535) || marks[5]&(1<<(group-10)) == 0 {
			t.Fatalf("bad mutation in group %d", group)
		}
	}
}

// Isolate first allocation and release from the storage checkpoint and
// guest transfer costs. Keep both the write size and the backing file fixed.
func BenchmarkAllocateWriteTruncate(b *testing.B) {
	const size = 4 << 20
	free := make([]uint64, size/block)
	for j := range free {
		free[j] = 4200 + uint64(j)
	}
	data := bytes.Repeat([]byte{0xff}, size)
	src := region{base: unsafe.Pointer(&data[0])}
	for _, request := range []struct {
		name  string
		bytes uint64
	}{{"64KiB", 64 << 10}, {"4MiB", size}} {
		b.Run(request.name, func(b *testing.B) {
			d, _, _ := runDisk(free...)
			b.SetBytes(size)
			b.ReportAllocs()
			for b.Loop() {
				for off := uint64(0); off < size; off += request.bytes {
					if d.write(1, testInode, off, 1, src, request.bytes) != request.bytes {
						b.Fatal("short write")
					}
				}
				if d.truncate(1, testInode, 0, 2) != 0 {
					b.Fatal("truncate")
				}
			}
			if !d.allocatorValid() || d.word(1036) != uint64(len(free)) {
				b.Fatal("bad allocation metadata")
			}
		})
	}
}

func TestMidVolumeReservations(t *testing.T) {
	for _, p := range []struct{ units, table, journal uint64 }{
		{1 << 17, 69, 32833},
		{1 << 18, 133, 163969},
		{2 << 18, 261, 295169},
	} {
		var sb [block]byte
		d := region{base: unsafe.Pointer(&sb[0]), units: p.units}
		d.set16(1024+206, p.table-6)
		d.set32(1024+288, p.journal)
		// Two 512-block inode tables follow the four bitmap blocks.
		first := p.table + 1024
		if d.dataRange(first-1, 1) || !d.dataRange(first, 1) ||
			d.dataRange(p.journal, 1) || d.dataRange(p.journal+4095, 2) ||
			!d.dataRange(p.journal+4096, 1) ||
			!d.dataRange(p.units-1, 1) || d.dataRange(p.units-1, 2) {
			t.Fatalf("incorrect reservations for %d blocks", p.units)
		}
	}
}
