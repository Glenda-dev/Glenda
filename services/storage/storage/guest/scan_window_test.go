//go:build !glendaguest

package guest

import (
	"testing"
	"unsafe"
)

func TestScanWindows(t *testing.T) {
	for offset := 0; offset < 8; offset++ {
		var words [25]uint64
		v := volume{blocks: 1536, marks: unsafe.Add(unsafe.Pointer(&words[0]), offset)}
		for j := uint64(0); j <= v.blocks; j++ {
			if j < v.blocks {
				*(*byte)(unsafe.Add(v.marks, j/8)) = 1 << (j % 8)
			}
			for _, i := range []uint64{0, 1, 63, 64, 511, 512, 1024, 1025, 1472, 1535} {
				want := v.blocks
				if j >= i {
					want = j
				}
				if n := v.nextDirty(i); n != want {
					t.Fatalf("offset=%d bit=%d start=%d got=%d", offset, j, i, n)
				}
			}
			if j < v.blocks {
				*(*byte)(unsafe.Add(v.marks, j/8)) = 0
			}
		}
	}
}
