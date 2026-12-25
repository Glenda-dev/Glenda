package guest

import (
	"bytes"
	"testing"
	"unsafe"
)

func TestRegionMoveAndClear(t *testing.T) {
	for _, n := range []int{0, 1, 7, 31, 32, 33, block + 3} {
		for _, offsets := range [][2]int{{1, 5}, {5, 1}, {0, 0}, {0, 8}} {
			dst, src := offsets[0], offsets[1]
			data := make([]byte, n+10)
			for j := range data {
				data[j] = byte(j + 1)
			}
			want := bytes.Clone(data)
			d := region{base: unsafe.Pointer(&data[0])}
			copy(want[dst:dst+n], want[src:src+n])
			d.copyFrom(uint64(dst), d, uint64(src), uint64(n))
			if !bytes.Equal(data, want) {
				t.Fatalf("copy %v length %d", offsets, n)
			}
			clear(want[dst : dst+n])
			d.clear(uint64(dst), uint64(n))
			if !bytes.Equal(data, want) {
				t.Fatalf("clear %v length %d", offsets, n)
			}
		}
	}
}

func TestBulkWriteMarksAndEOF(t *testing.T) {
	const base = 4135
	const i = block
	disk := make([]byte, (base+4)*block)
	marks := make([]byte, blocks/8)
	var count uint64
	d := region{base: unsafe.Pointer(&disk[0]), marks: unsafe.Pointer(&marks[0]), count: &count}
	d.set16(i, regular)
	d.set32(i+32, 0x80000)
	d.extentHeader(i+40, 4)
	d.set16(i+42, 1)
	d.set32(i+52, 2)
	d.set16(i+56, 4)
	d.set32(i+60, base)
	payload := bytes.Repeat([]byte{0x5a}, 2*block+5)
	src := region{base: unsafe.Pointer(&payload[0])}
	n := uint64(len(payload))
	for range 2 {
		if d.write(1, i, 2*block+3, 0, src, n) != n {
			t.Fatal("short write")
		}
		if count != 4 || marks[0] != 2 || marks[base/8] != 0x80 || marks[base/8+1] != 3 {
			t.Fatal("dirty set", count, marks[0], marks[base/8:base/8+2])
		}
	}
	buf := bytes.Repeat([]byte{0xff}, 4*block+9)
	dst := region{base: unsafe.Pointer(&buf[0])}
	if got := d.read(1, i, 1, dst, uint64(len(buf))); got != 4*block+7 {
		t.Fatal("EOF", got)
	}
	want := append(make([]byte, 2*block+2), payload...)
	want = append(want, 0xff, 0xff)
	if !bytes.Equal(buf, want) {
		t.Fatal("hole, payload or EOF mismatch")
	}
}

func TestRunStopsAtNextSubtree(t *testing.T) {
	const i = block
	const leaf = 2 * block
	disk := make([]byte, 8*block)
	d := region{base: unsafe.Pointer(&disk[0])}
	d.set16(i, regular)
	d.setSize(i, 3*block)
	d.set32(i+32, 0x80000)
	d.extentHeader(i+40, 4)
	d.set16(i+42, 2)
	d.set16(i+46, 1)
	d.set32(i+56, 2)
	d.set32(i+64, 2)
	d.set32(i+68, 3) // Next leaf has an invalid checksum.
	d.extentHeader(leaf, 340)
	d.set16(leaf+2, 1)
	d.set32(leaf+20, 4)
	for _, length := range []uint64{3, 32771, 1} {
		d.set16(leaf+16, length)
		d.set32(leaf+block-4, uint64(d.crc(d.inodeSeed(1, i), leaf, block-4)))
		var buf [3 * block]byte
		if d.read(1, i, 0, region{base: unsafe.Pointer(&buf[0])}, 3*block) != ioError {
			t.Fatalf("length %d skipped corrupt subtree", length)
		}
	}
}

func TestRegionCopyBoundaries(t *testing.T) {
	lengths := []int{
		0, 1, 7, 8, 63, 64, 127, 128, 255, 256, 257, 319, 320, 321,
		block - 1, block, block + 1, 65535, 65536, 65537, 4<<20 + 3,
	}
	for _, n := range lengths {
		gap := (n + 7) &^ 7
		offsets := [][2]int{
			{8, 8}, {8, 16}, {16, 8}, // Same bytes and both overlap directions.
			{8, 8 + gap}, {8 + gap, 8}, // Disjoint, both ends word aligned.
			{8, 9 + gap}, {9 + gap, 8}, {9, 9 + gap}, // One or both ends unaligned.
			{8, 8 + n}, {8 + n, 8}, // Exactly adjacent, in either order.
		}
		original := make([]byte, n+gap+24)
		for j := range original {
			original[j] = byte(j*47 + j/31)
		}
		data, want := make([]byte, len(original)), make([]byte, len(original))
		d := region{base: unsafe.Pointer(&data[0])}
		for _, pair := range offsets {
			dst, src := pair[0], pair[1]
			copy(data, original)
			copy(want, original)
			copy(want[dst:dst+n], want[src:src+n])
			d.copyFrom(uint64(dst), d, uint64(src), uint64(n))
			if !bytes.Equal(want, data) {
				t.Fatalf("copy %v length %d changed the wrong bytes", pair, n)
			}
		}
	}
}
