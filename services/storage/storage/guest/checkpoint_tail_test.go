//go:build !glendaguest

package guest

import (
	"slices"
	"testing"
	"unsafe"
)

// This uses a byte-by-byte oracle independent of nextDirty. The resident
// service owns a serialized grant and includes block zero exactly once.
func TestCheckpointTail(t *testing.T) {
	old := HostGate
	defer func() { HostGate = old }()
	type req struct{ op, pos, n uint64 }
	for _, blocks := range []uint64{65536, 2097152} {
		for _, offset := range []int{0, 1} {
			for _, bits := range [][]uint64{
				nil, {0}, {0, 1, 2, 63, 64, 65, 511, 512, 4095, 4096},
				{1, 7, 8, 63, 64, 127, 128, blocks - 65, blocks - 64, blocks - 1},
				{blocks - 1}, {blocks - 2, blocks - 1}, {blocks - 2049},
			} {
				raw := make([]uint64, blocks/64+1)
				marks := unsafe.Slice((*byte)(unsafe.Pointer(&raw[0])), int(blocks/8)+1)[offset:][:blocks/8]
				set := func(i uint64) { marks[i/8] |= 1 << (i % 8) }
				for _, i := range bits {
					set(i)
				}
				if len(bits) == 1 && bits[0] == blocks-2049 {
					for i := blocks - 2048; i < blocks; i++ {
						set(i)
					}
				}
				orig := slices.Clone(marks)
				vol := volume{blocks: blocks, marks: unsafe.Pointer(&marks[0]), gate: 55}
				want := []req{}
				n := uint64(0)
				for i := uint64(0); i < blocks; i++ {
					if i != 0 && marks[i/8]&(1<<(i%8)) == 0 {
						continue
					}
					n++
					j := len(want) - 1
					if j >= 0 && want[j].pos+want[j].n == i*block && want[j].n < 4<<20 {
						want[j].n += block
					} else {
						want = append(want, req{5, i * block, block})
					}
				}
				want = append(want, req{6, 0, 0})
				for fail := -1; fail < len(want); fail++ {
					for _, short := range []bool{false, true} {
						calls := 0
						HostGate = func(g, h, op, pos, size, c, e uint64) uint64 {
							if calls >= len(want) || g != 55 || h != 6 || c != 0 || e != 0 || want[calls] != (req{op, pos, size}) {
								t.Fatalf("unexpected request #%d blocks=%d skew=%d bits=%v", calls, blocks, offset, bits)
							}
							calls++
							if calls-1 == fail {
								if short {
									return 1
								}
								return ^uint64(109) // -ETIMEDOUT
							}
							return size
						}
						rc := vol.checkpoint(n)
						expected, stop := uint64(0), len(want)
						if fail >= 0 {
							expected, stop = ^uint64(109), fail+1
							if short {
								expected = ioError
							}
						}
						if rc != expected || calls != stop || !slices.Equal(marks, orig) {
							t.Fatalf("rc=%d calls=%d expected %d and %d", int64(rc), calls, int64(expected), stop)
						}
					}
				}
			}
		}
	}
}

// A stale counter must be rejected before any call to the disk. Supply
// only a zeroed header so skipping the recount would return unsupported.
func TestCheckpointTailCounter(t *testing.T) {
	prev, gate := frozen, HostGate
	defer func() { frozen, HostGate = prev, gate }()
	frozen = false
	HostGate = func(g, h, op, a, n, c, e uint64) uint64 {
		t.Fatal("I/O despite inconsistent counter")
		return 0
	}
	var header [1024]uint64
	bits := make([]uint64, 32768)
	bits[0] = 3 // bit zero is excluded from the independent counter
	bits[len(bits)-1] = 1 << 63
	for _, count := range []uint64{0, 1, 3} {
		v := volume{base: unsafe.Pointer(&header[0]), marks: unsafe.Pointer(&bits[0]), count: &count, gate: 55}
		if rc := dispatch(4, v, 8<<30); rc != corrupt {
			t.Fatalf("count=%d got %d", count, int64(rc))
		}
	}
}
