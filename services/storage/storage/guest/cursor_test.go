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
	old, fr, pc, r, c := HostGate, frozen, pendingClean, receipt, suspended
	defer func() { HostGate, frozen, pendingClean, receipt, suspended = old, fr, pc, r, c }()
	const (
		first   = "79c43a674213f1f59d9c1919af65b341ab06ea429dcd04ee314869c3f43bb63d"
		live    = "2cb969d00e7513fc4957dde010479b7be3b4a931b90bd7d23a297abce988e8de"
		unmount = "3424a892957f7656f417bbc7f32f07f904d6294c75f145a22d1664c8194960e1"
	)
	for _, tc := range []struct {
		mounted, live, async bool
		want                 string
	}{
		{true, false, false, first},
		{true, false, true, first},
		{true, true, false, live},
		{true, true, true, live},
		{false, false, false, unmount},
	} {
		frozen, pendingClean, receipt = false, false, 0
		d := mapVolume(t, blocks)
		d.deferFlush = tc.async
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
			if g != 55 || b != 6 || (op != 6 || !tc.async) && c|e != 0 {
				t.Fatal("gate")
			}
			fmt.Fprintf(h, "%d:%d:%d\n", op, off, n)
			if op == 4 {
				copy(d.blockAt(0), oldSuper[:])
			}
			if op == 6 {
				barriers++
				if tc.async {
					if c != journalMode || e != uint64(barriers) {
						t.Fatal("wrong phase")
					}
					return e + 16
				}
			}
			if n != 0 {
				h.Write(unsafe.Slice((*byte)(d.ptr(off)), n))
			}
			return n
		}
		mode := uint64(2)
		if tc.mounted {
			mode = 4
		}
		r := dispatch(mode, d, volumeBytes)
		for int64(r) > 0 {
			if !tc.async || r != uint64(barriers+16) || barriers > 5 {
				t.Fatal("invalid ticket")
			}
			r = dispatchReceipt(mode, d, volumeBytes, r, 0)
		}
		if r != 0 {
			t.Fatal(int64(r))
		}
		h.Write(d.blockAt(0))
		h.Write(d.blockAt(d.js))
		want := 6
		if tc.mounted {
			want--
		}
		if got := fmt.Sprintf("%x", h.Sum(nil)); got != tc.want || barriers != want {
			t.Errorf("mounted=%v live=%v async=%v got %s barriers=%d", tc.mounted, tc.live, tc.async, got, barriers)
		}
	}
}

// Only a matching completion can advance. A device failure at any of
// the five durability points freezes the window with its marks intact.
func TestJournalReceipts(t *testing.T) {
	old, fr, pc, r, c := HostGate, frozen, pendingClean, receipt, suspended
	defer func() { HostGate, frozen, pendingClean, receipt, suspended = old, fr, pc, r, c }()
	for fail := uint64(0); fail <= 5; fail++ {
		frozen, pendingClean, receipt = false, false, 0
		d := mapVolume(t, blocks)
		prepareJournalHeader(t, d)
		var marks [blocks / 64]uint64
		d.marks = unsafe.Pointer(&marks[0])
		marks[1] = 1
		d.deferFlush = true
		var phase, calls uint64
		HostGate = func(g, h, op, pos, n, mode, k uint64) uint64 {
			calls++
			if op != 6 {
				if mode|k != 0 {
					t.Fatal("detached data")
				}
				return n
			}
			phase++
			if k != phase || mode != journalMode || n|pos != 0 {
				t.Fatal("out-of-order barrier")
			}
			return phase + 16
		}
		id := dispatch(4, d, volumeBytes)
		for int64(id) > 0 {
			if id != phase+16 || phase > 5 || !frozen || pendingClean || marks[1] != 1 {
				t.Fatal("premature retirement")
			}
			before := calls
			if dispatch(1, d, volumeBytes) != ioError || dispatch(3, d, volumeBytes) != ioError || dispatchReceipt(4, d, volumeBytes, id+1, 0) != stale || calls != before {
				t.Fatal("accepted stale or dependent call")
			}
			status := uint64(0)
			if phase == fail {
				status = unsupported
			}
			previous := id
			id = dispatchReceipt(4, d, volumeBytes, id, status)
			if dispatchReceipt(4, d, volumeBytes, previous, 0) != stale {
				t.Fatal("duplicated receipt")
			}
		}
		if receipt != 0 || suspended != (cursor{}) {
			t.Fatal("cursor leak")
		}
		if fail == 0 {
			if id != 0 || phase != 5 || marks[1] != 0 || frozen || !pendingClean || d.be(d.js+28) != 0 || d.be(d.js+24) != 1 {
				t.Fatal("incomplete transaction")
			}
		} else if id != unsupported || phase != fail || marks[1] != 1 || !frozen || pendingClean || dispatch(4, d, volumeBytes) != ioError {
			t.Fatal("lost persistence error")
		}
	}
}
