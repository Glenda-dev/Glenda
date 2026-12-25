package guest

import (
	"testing"
	"unsafe"
)

// Exercise both reuse and eviction without including directory lookup or I/O.
// The three-block path fits in the current window. The larger sequential
// walk also changes the cache footprint of the source blocks.
func BenchmarkDirectoryCRC(b *testing.B) {
	for _, trial := range []struct {
		name string
		span uint64
	}{{"same", 1}, {"pair", 2}, {"rotate", 3}, {"evict", uint64(len(leaves) + 1)}, {"walk", 128}} {
		b.Run(trial.name, func(b *testing.B) {
			const i = 256
			words := make([]uint64, (trial.span+1)*block/8)
			d := region{base: unsafe.Pointer(&words[0])}
			for j := uint64(1); j <= trial.span; j++ {
				pos := j * block
				d.initDirBlock(pos)
				d.set32(pos, j)
				d.set32(pos+block-4, uint64(d.crc(d.inodeSeed(2, i), pos, block-12)))
			}
			b.SetBytes(block)
			b.ReportAllocs()
			j := uint64(0)
			for b.Loop() {
				if !d.validDirectoryBlock(2, i, (j+1)*block, j*block) {
					b.Fatal("valid directory block rejected")
				}
				j++
				if j == trial.span {
					j = 0
				}
			}
		})
	}
}
