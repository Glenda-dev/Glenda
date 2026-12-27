//go:build linux && !glendaguest && (amd64 || arm64 || riscv64 || loong64)

package guest

import (
	"crypto/sha256"
	"fmt"
	"testing"
	"unsafe"
)

// Golden transcripts from the synchronous writer before introducing the
// cursor. Include every request, its exact data and both final headers.
func TestCursorTranscript(t *testing.T) {
	old := HostGate
	defer func() { HostGate = old }()
	for _, tc := range []struct {
		mounted, live bool
		want          string
	}{
		{true, false, "69ecbfa8031b26dde9baeb9bb6606e1e9cd3c2f0764ac2d24ebcb5422a0e22a3"}, {true, true, "50172c12d476d8bddd2a88734091f2833f6eb1fcd4d28e3bc448bcf7bfdbe135"}, {false, false, "2f1b487a366559d094346b194e119a06e94a319e5d17903e00a33fd38c669de7"},
	} {
		d := mapVolume(t, blocks)
		prepareJournalHeader(t, d)
		var marks [blocks / 64]uint64
		d.marks = unsafe.Pointer(&marks[0])
		d.putBE(d.js+24, ^uint32(0))
		d.needsRecovery(tc.live)
		var oldSuper [block]byte
		copy(oldSuper[:], d.blockAt(0))
		d.putLE(super+12, 123)
		d.needsRecovery(false)
		// Multiple descriptors, escaped data, a split transfer and a sparse tail.
		for i := uint64(1024); i < 2054; i++ {
			marks[i/64] |= 1 << (i % 64)
			d.putBE(i*block, uint32(i))
		}
		marks[blocks/64-1] = 1 << 63
		d.putBE(1030*block, magic)
		h := sha256.New()
		barriers := 0
		HostGate = func(g, b, op, off, n, c, e uint64) uint64 {
			if g != 55 || b != 6 || c|e != 0 {
				t.Fatal("gate")
			}
			fmt.Fprintf(h, "%d:%d:%d\n", op, off, n)
			if op == 4 {
				copy(d.blockAt(0), oldSuper[:])
			}
			if op == 6 {
				barriers++
			}
			if n != 0 {
				h.Write(unsafe.Slice((*byte)(d.ptr(off)), n))
			}
			return n
		}
		if r := d.sync(1032, tc.mounted); r != 0 {
			t.Fatal(int64(r))
		}
		h.Write(d.blockAt(0))
		h.Write(d.blockAt(d.js))
		want := 6
		if tc.mounted {
			want--
		}
		if got := fmt.Sprintf("%x", h.Sum(nil)); got != tc.want || barriers != want {
			t.Errorf("mounted=%v live=%v got %s barriers=%d", tc.mounted, tc.live, got, barriers)
		}
	}
}
