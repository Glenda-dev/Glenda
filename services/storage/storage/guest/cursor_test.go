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
		write                int
		want                 string
	}{
		{true, false, false, 0, first},
		{true, false, true, 0, first},
		{true, false, true, 1, first},
		{true, false, true, 3, first},
		{true, true, false, 0, live},
		{true, true, true, 0, live},
		{true, true, true, 1, live},
		{true, true, true, 3, live},
		{true, true, true, 4, live},
		{true, false, true, 4, first},
		{false, false, false, 0, unmount},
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
		barriers, writes := 0, 0
		HostGate = func(g, b, op, off, n, c, e uint64) uint64 {
			write := op == 5 && ((tc.write != 0 && barriers == 2) || tc.write >= 3 && (barriers == 1 || barriers == 4))
			home := tc.write == 4 && barriers == 3 && op == 5
			if g != 55 || !home && (b != 6 || !write && (op != 6 || !tc.async) && c|e != 0) {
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
			if home {
				if c != homeMode || e != 4 {
					t.Fatal("bad home write")
				}
				return 100 + off/block
			}
			if write {
				if c != commitMode || e != uint64(barriers+1) || n != block ||
					(e == 3 && d.be(off+4) != commit) || (e != 3 && off != d.js) {
					t.Fatal("wrong commit")
				}
				writes++
				return 40 + e
			}
			return n
		}
		mode := uint64(2)
		if tc.mounted {
			mode = 4
		}
		r := dispatch(mode, d, volumeBytes)
		for int64(r) > 0 {
			if !tc.async || (!(tc.write == 4 && r >= 100) && r != uint64(barriers+16) && !(tc.write != 0 && r == uint64(41+barriers))) || barriers > 5 {
				t.Fatal("invalid ticket")
			}
			d.deferHomes = tc.write == 4 && (r == 19 || r >= 100)
			d.deferCommit = tc.write != 0 && r == 18 || tc.write >= 3 && (r == 17 || r == 20)
			r = dispatchReceipt(mode, d, volumeBytes, r, 0)
		}
		if r != 0 || writes != min(tc.write, 3) {
			t.Fatal(int64(r), writes)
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

// The commit page stays exclusively owned through DEVICE completion. A
// dependent call joins it once and must issue the third flush before homes.
func TestCommitWriteLease(t *testing.T) {
	old, fr, pc, r, c := HostGate, frozen, pendingClean, receipt, suspended
	defer func() { HostGate, frozen, pendingClean, receipt, suspended = old, fr, pc, r, c }()
	for _, mode := range []string{"inline", "drain", "reject", "eio", "short"} {
		frozen, pendingClean, receipt = false, false, 0
		d := mapVolume(t, blocks)
		prepareJournalHeader(t, d)
		var marks [blocks / 64]uint64
		d.marks = unsafe.Pointer(&marks[0])
		marks[1] = 1
		d.deferFlush = true
		var phases, writes int
		var tail uint64
		var data [block]byte
		HostGate = func(g, h, op, pos, n, tag, phase uint64) uint64 {
			if op == 6 {
				phases++
				if phases <= 2 {
					return uint64(phases)
				}
				if phases == 3 && writes != 1 {
					t.Fatal("missing commit")
				}
				return 0
			}
			if phases == 0 && op == 5 {
				tail = pos + n - block
			}
			if phases == 2 {
				if writes != 0 || op != 5 || tag != commitMode || phase != 3 || pos != tail || n != block || d.be(tail+4) != commit {
					t.Fatal("wrong commit loan")
				}
				copy(data[:], d.blockAt(tail))
				writes++
				switch mode {
				case "inline":
					return 0
				case "reject":
					return unsupported
				}
				return 123
			}
			return n
		}
		id := dispatch(4, d, volumeBytes)
		if id != 1 || dispatchReceipt(4, d, volumeBytes, id, 0) != 2 {
			t.Fatal("publish")
		}
		d.deferCommit = true
		id = dispatchReceipt(4, d, volumeBytes, 2, 0)
		d.deferCommit, d.deferFlush = false, false
		if mode != "inline" && mode != "reject" {
			if id != 123 || phases != 2 || !frozen || dispatch(3, d, volumeBytes) != ioError ||
				dispatchReceipt(4, d, volumeBytes, 2, 0) != stale ||
				data != *(*[block]byte)(d.ptr(tail)) {
				t.Fatal("borrowed page changed")
			}
			var status uint64
			if mode == "eio" {
				status = ioError
			}
			if mode == "short" {
				status = 512
			}
			id = dispatchReceipt(4, d, volumeBytes, id, status)
			if dispatchReceipt(4, d, volumeBytes, 123, 0) != stale {
				t.Fatal("repeated write")
			}
		}
		if mode == "inline" || mode == "drain" {
			if id != 0 || frozen || phases != 5 || marks[1] != 0 {
				t.Fatal(mode, id, phases)
			}
		} else if !frozen || phases != 2 || marks[1] != 1 || (mode == "reject" && id != unsupported) || (mode != "reject" && id != ioError) {
			t.Fatal(mode, id, phases)
		}
	}
}

// No later barrier, publication or home write can follow a failed detached
// write. The journal must remain frozen even when only retirement failed.
func TestDetachedPageFailure(t *testing.T) {
	old, fr, pc, r, c := HostGate, frozen, pendingClean, receipt, suspended
	defer func() { HostGate, frozen, pendingClean, receipt, suspended = old, fr, pc, r, c }()
	for _, failAt := range []uint64{2, 3, 5} {
		frozen, pendingClean, receipt = false, false, 0
		d := mapVolume(t, blocks)
		prepareJournalHeader(t, d)
		var marks [blocks / 64]uint64
		d.marks = unsafe.Pointer(&marks[0])
		marks[1] = 1
		d.deferFlush = true
		var flushed, calls, borrowed uint64
		HostGate = func(g, h, op, pos, n, tag, phase uint64) uint64 {
			calls++
			if op == 6 {
				flushed++
				if flushed != phase || phase >= failAt {
					t.Fatal("advanced past failed write", failAt, phase)
				}
				return phase
			}
			if tag == commitMode {
				if phase != flushed+1 || n != block || (phase != 3 && pos != d.js) {
					t.Fatal("wrong page", phase)
				}
				borrowed = pos
				return 10 + phase
			}
			return n
		}
		id := dispatch(4, d, volumeBytes)
		for id != 10+failAt {
			if int64(id) <= 0 || calls > 32 {
				t.Fatal("missing write", failAt, id)
			}
			d.deferCommit = id == 1 || id == 2 || id == 4
			id = dispatchReceipt(4, d, volumeBytes, id, 0)
		}
		d.deferCommit = false
		page := *(*[block]byte)(d.ptr(borrowed))
		before := calls
		if dispatch(3, d, volumeBytes) != ioError || dispatchReceipt(4, d, volumeBytes, id+1, 0) != stale ||
			dispatchReceipt(4, d, volumeBytes, id, unsupported) != unsupported ||
			dispatchReceipt(4, d, volumeBytes, id, 0) != stale || calls != before || !frozen ||
			pendingClean || marks[1] != 1 || receipt != 0 || suspended != (cursor{}) ||
			page != *(*[block]byte)(d.ptr(borrowed)) {
			t.Fatal("failed page escaped", failAt)
		}
	}
}
