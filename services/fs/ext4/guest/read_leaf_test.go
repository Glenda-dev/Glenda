package guest

import (
	"bytes"
	"testing"
	"unsafe"
)

// Build a 64 KiB file. Zero selects one inline extent. Other cases use
// one external leaf with one unused disk block between each pair of runs.
func readFixture(runs uint64) (region, []byte) {
	const i = block
	disk := make([]byte, 36*block)
	d := region{base: unsafe.Pointer(&disk[0])}
	d.set16(i, regular)
	d.setSize(i, 16*block)
	d.set32(i+32, 0x80000)
	h := uint64(i + 40)
	d.extentHeader(h, 4)
	if runs == 0 {
		runs = 1
	} else {
		d.set16(h+2, 1)
		d.set16(h+6, 1)
		d.set32(h+16, 2)
		h = 2 * block
		d.extentHeader(h, 340)
	}
	d.set16(h+2, runs)
	length := uint64(16) / runs
	want := make([]byte, 16*block)
	for j := uint64(0); j < runs; j++ {
		e := h + 12*(j+1)
		base := 4 + j*(length+1)
		d.set32(e, j*length)
		d.set16(e+4, length)
		d.set32(e+8, base)
		for k := uint64(0); k < length*block; k++ {
			value := byte(j + 1 + k%233)
			d.put(base*block+k, value)
			want[j*length*block+k] = value
		}
	}
	if h == 2*block {
		d.set32(h+block-4, uint64(d.crc(d.inodeSeed(1, i), h, block-4)))
	}
	return d, want
}

func TestReadLeafScope(t *testing.T) {
	const leaf = 2 * block
	d, want := readFixture(16)
	data := bytes.Repeat([]byte{0xaa}, len(want))
	dst := region{base: unsafe.Pointer(&data[0])}
	read := func() uint64 { return d.read(1, block, 7, dst, uint64(len(data))) }
	end := len(data) - 7
	if read() != uint64(end) || !bytes.Equal(data[:end], want[7:]) ||
		!bytes.Equal(data[end:], bytes.Repeat([]byte{0xaa}, 7)) {
		t.Fatal("fragmented data or EOF")
	}
	// Reuse across a hole must clear exactly the unwritten range.
	d.set16(leaf+12*5+4, 32769)
	d.set32(leaf+block-4, uint64(d.crc(d.inodeSeed(1, block), leaf, block-4)))
	clear(want[4*block : 5*block])
	if read() != uint64(end) || !bytes.Equal(data[:end], want[7:]) {
		t.Fatal("unwritten extent or adjacent data")
	}
	// A fresh read must validate the same block again.
	d.put(leaf+3000, 1)
	if read() != ioError {
		t.Fatal("stale checksum accepted")
	}
	// Even a correctly sealed leaf must reject an invalid later extent.
	d.set16(leaf+12*16+4, 0)
	d.set32(leaf+block-4, uint64(d.crc(d.inodeSeed(1, block), leaf, block-4)))
	if read() != ioError {
		t.Fatal("invalid later extent accepted")
	}
}

func TestReadAcrossExtentLeaves(t *testing.T) {
	const root, left, right, index = block + 40, 2 * block, 3 * block, 35 * block
	d, want := readFixture(16)
	seal := func(at uint64) {
		d.set32(at+block-4, uint64(d.crc(d.inodeSeed(1, block), at, block-4)))
	}
	// Move the final eight entries to a second, independently sealed leaf.
	d.extentHeader(right, 340)
	d.set16(left+2, 8)
	d.set16(right+2, 8)
	for k := uint64(0); k < 8*12; k++ {
		d.put(right+12+k, d.byteAt(left+9*12+k))
		d.put(left+9*12+k, 0)
	}
	seal(left)
	seal(right)
	d.extentHeader(index, 340)
	d.set16(index+2, 2)
	d.set16(index+6, 1)
	d.set32(index+16, left/block)
	d.set32(index+24, 8)
	d.set32(index+28, right/block)
	seal(index)
	d.set16(root+6, 2)
	d.set32(root+16, index/block)
	data := make([]byte, len(want))
	dst := region{base: unsafe.Pointer(&data[0])}
	read := func() uint64 { return d.read(1, block, 0, dst, uint64(len(data))) }
	for _, at := range []uint64{right, left, index} {
		clear(data)
		if read() != uint64(len(data)) || !bytes.Equal(data, want) {
			t.Fatal("read across two leaves")
		}
		d.put(at+3000, 1)
		if read() != ioError {
			t.Fatalf("corrupt extent node %d accepted", at/block)
		}
		d.put(at+3000, 0)
	}
}

func BenchmarkReadLeaf(b *testing.B) {
	for _, tc := range []struct {
		name    string
		runs, n uint64
	}{
		{"inline64K", 0, 16 * block},
		{"single4K", 16, block},
		{"four64K", 4, 16 * block},
		{"sixteen64K", 16, 16 * block},
	} {
		b.Run(tc.name, func(b *testing.B) {
			d, want := readFixture(tc.runs)
			buf := make([]byte, tc.n)
			dst := region{base: unsafe.Pointer(&buf[0])}
			b.SetBytes(int64(tc.n))
			b.ReportAllocs()
			for b.Loop() {
				if d.read(1, block, 0, dst, tc.n) != tc.n {
					b.Fatal("read")
				}
			}
			if !bytes.Equal(buf, want[:tc.n]) {
				b.Fatal("data")
			}
		})
	}
}
