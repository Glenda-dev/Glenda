package guest

import (
	"testing"
	"unsafe"
)

func TestLeafSnapshot(t *testing.T) {
	const i, pos = 256, block
	var a, b [2*block/8 + 1]uint64
	d := region{base: unsafe.Pointer(&a[0])}
	reset := func() {
		dispatch(1, nil, d, 0, region{}, 0)
		for slot := range leaves {
			if leaves[slot].disk != 0 {
				t.Fatal("mount retained a snapshot")
			}
		}
		if nextLeaf != 0 {
			t.Fatal("mount did not invalidate snapshots")
		}
	}
	reset()
	defer reset()
	seal := func() {
		d.set32(pos+block-4, uint64(d.crc(d.inodeSeed(2, i), pos, block-12)))
	}
	valid := func() bool { return d.validDirectoryBlock(2, i, pos, 0) }
	d.initDirBlock(pos)
	seal()
	if !valid() || !valid() || leaves[0].disk != uintptr(d.base) {
		t.Fatal("cold or warm validation")
	}
	for j := uint64(0); j < block; j++ {
		v := d.byteAt(pos + j)
		d.put(pos+j, v^1)
		if valid() {
			t.Fatalf("accepted corrupt byte %d", j)
		}
		d.put(pos+j, v)
		if !valid() {
			t.Fatalf("rejected repair at %d", j)
		}
	}
	d.set32(i+100, 1)
	if valid() {
		t.Fatal("changed generation")
	}
	d.put(pos+12, 3)
	seal()
	if !valid() || !valid() {
		t.Fatal("resealed directory")
	}
	b = a
	d.base = unsafe.Pointer(&b[0])
	if !valid() || leaves[1].disk != uintptr(d.base) {
		t.Fatal("distinct mapping")
	}
	reset()
	d.set32(i+32, 0x1000)
	if valid() || !d.validDirectoryBlock(2, i, pos, block) || leaves[0].disk != 0 {
		t.Fatal("indexed directory")
	}
	d.set32(i+32, 0)
	copy(unsafe.Slice((*byte)(d.ptr(4)), 2*block), unsafe.Slice((*byte)(d.base), 2*block))
	d.base = d.ptr(4)
	if !valid() || leaves[0].disk != 0 {
		t.Fatal("four-byte alignment")
	}
}

func TestLeafWindow(t *testing.T) {
	const i = 256
	var backing [(len(leaves) + 2) * block / 8]uint64
	d := region{base: unsafe.Pointer(&backing[0])}
	reset := func() { dispatch(1, nil, d, 0, region{}, 0) }
	reset()
	defer reset()
	for k := 0; k < len(leaves)+1; k++ {
		pos := uint64(k+1) * block
		d.initDirBlock(pos)
		d.set32(pos+block-4, uint64(d.crc(d.inodeSeed(2, i), pos, block-12)))
		if !d.validDirectoryBlock(2, i, pos, pos-block) || leaves[k%len(leaves)].pos != pos {
			t.Fatalf("snapshot eviction at %d", k)
		}
	}
	for k := range leaves {
		pos := leaves[k].pos
		d.put(pos+8, 1)
		if d.validDirectoryBlock(2, i, pos, pos-block) {
			t.Fatalf("corrupt slot %d", k)
		}
		d.put(pos+8, 0)
		if !d.validDirectoryBlock(2, i, pos, pos-block) {
			t.Fatalf("repair in slot %d", k)
		}
	}
	reset()
	for k := range leaves {
		if leaves[k].disk != 0 {
			t.Fatalf("snapshot %d survived mount", k)
		}
	}
}
