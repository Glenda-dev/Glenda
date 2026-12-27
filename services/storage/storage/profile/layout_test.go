package ext4profile

import "testing"

func TestGrant(t *testing.T) {
	for n := uint64(1); n <= 32; n++ {
		size := n * PairBytes
		if !Grant(size, false) || Grant(size, true) || Grant(size-4096, false) || Grant(size+4096, false) {
			t.Fatal(size)
		}
	}
	for _, size := range []uint64{0, 224 << 20, 384 << 20, 33 * PairBytes, ^uint64(0)} {
		if Grant(size, false) {
			t.Fatal(size)
		}
	}
	if !Grant(224<<20, true) {
		t.Fatal("paged contract")
	}
}

func TestMetadataBoundaries(t *testing.T) {
	const blocks = 64 * Group
	for _, reserve := range []uint64{1, 15, 31, 1023} {
		for group := uint64(0); group < 64; group++ {
			start := group * Group
			prefix := uint64(0)
			if group%2 == 0 {
				prefix = 1028
			}
			switch group {
			case 0, 1, 3, 5, 7, 9, 25, 27, 49:
				prefix += reserve + 2
			}
			if !Data(blocks, reserve, start+prefix, 1) || prefix != 0 && (Data(blocks, reserve, start, 1) || Data(blocks, reserve, start+prefix-1, 2)) || group != 0 && Data(blocks, reserve, start-1, 2) != (prefix == 0) {
				t.Fatal(group, prefix)
			}
		}
	}
	if Data(blocks, 31, ^uint64(0), 1) || Data(blocks, 31, blocks-1, ^uint64(0)) || Data(blocks, 31, 8192, 0) {
		t.Fatal("invalid range")
	}
}
