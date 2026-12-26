//go:build !glendaguest

package guest

import (
	"bytes"
	"encoding/binary"
	"testing"
	"unsafe"
)

// Encode each ABI field separately, including signed seconds before the epoch.
// All nanosecond fields, reserved fields and padding start zero.
func referenceStat(p *[512]uint64, extended bool, major, minor uint32) []byte {
	var out [256]byte
	u64 := func(i int, v uint64) { binary.LittleEndian.PutUint64(out[i:], v) }
	u32 := func(i int, v uint64) { binary.LittleEndian.PutUint32(out[i:], uint32(v)) }
	if extended {
		u32(0, 0x7ff)
		u32(4, 4096)
		u32(16, p[13])
		u32(20, p[11])
		u32(24, p[12])
		binary.LittleEndian.PutUint16(out[28:], uint16(p[9]))
		u64(32, p[8])
		u64(40, p[10])
		u64(48, p[14])
		u64(64, p[15])
		u64(96, p[17])
		u64(112, p[16])
		u32(128, uint64(major))
		u32(132, uint64(minor))
		u32(140, 1)
		return out[:]
	}
	n := 128
	out[0] = 1
	if p[8]>>40 != 0 {
		out[0] = 2
	}
	u64(8, p[8])
	if p[1] == 62 {
		n = 144
		u64(16, p[13])
		u32(24, p[9])
		u32(28, p[11])
		u32(32, p[12])
		u64(40, p[18])
		u64(56, 4096)
	} else {
		u32(16, p[9])
		u32(20, p[13])
		u32(24, p[11])
		u32(28, p[12])
		u64(32, p[18])
		u32(56, 4096)
	}
	u64(48, p[10])
	u64(64, p[14])
	u64(72, p[15])
	u64(88, p[16])
	u64(104, p[17])
	return out[:n]
}

func TestStatLayouts(t *testing.T) {
	const major, minor = 0xa5b, 0xfedcb
	var storage [34]uint64
	data := unsafe.Slice((*byte)(unsafe.Pointer(&storage[0])), len(storage)*8)
	b := elfBuffer{unsafe.Pointer(&storage[1])}
	for _, arch := range []uint64{62, 183, 243} {
		for _, extended := range []bool{false, true} {
			for _, ino := range []uint64{0, 1<<40 - 1, 1 << 40, ^uint64(0)} {
				var p [512]uint64
				p[1], p[8], p[9], p[10] = arch, ino, 0106754, ^uint64(126)
				p[11], p[12], p[13], p[14] = 0xfa320001, 0xa5432100, 0x87654321, 1<<43+9
				p[15], p[16], p[17] = ^uint64(0), 1<<63, 0x123456789abcdef
				p[18] = minor&255 | major<<8 | (minor&^255)<<12
				want := referenceStat(&p, extended, major, minor)
				for i := range data {
					data[i] = 0xa5
				}
				expected := bytes.Clone(data)
				copy(expected[8:], want)
				if n := b.packStat(&p, extended); n != uint64(len(want)) {
					t.Fatalf("arch %d statx %v length %d", arch, extended, n)
				}
				for i, v := range expected {
					if data[i] != v {
						t.Fatalf("arch %d statx %v ino %x byte %d got %02x want %02x", arch, extended, ino, i-8, data[i], v)
					}
				}
			}
		}
	}
}

func TestStatLoanAlignment(t *testing.T) {
	var storage [34]uint64
	var p [512]uint64
	p[8] = 7
	for i := 1; i < 8; i++ {
		b := elfBuffer{unsafe.Add(unsafe.Pointer(&storage[0]), i)}
		if b.packStat(&p, true) != 0 || storage != [34]uint64{} {
			t.Fatalf("unaligned loan at %d", i)
		}
	}
	if (elfBuffer{}).packStat(&p, false) != 0 {
		t.Fatal("nil loan")
	}
}
