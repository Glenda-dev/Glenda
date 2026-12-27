//go:build linux && !glendaguest && (amd64 || arm64 || riscv64 || loong64)

package guest

import (
	"testing"
	"unsafe"
)

func TestHomeWriteback(t *testing.T) {
	old, fr, pc, r, c := HostGate, frozen, pendingClean, receipt, suspended
	defer func() { HostGate, frozen, pendingClean, receipt, suspended = old, fr, pc, r, c }()
	for _, tc := range []struct {
		fail, drain int
		inline      bool
		status      uint64
	}{
		{}, {inline: true}, {drain: 1}, {drain: 2}, {drain: 4},
		{fail: 1, status: unsupported}, {fail: 2, status: 512}, {fail: 4, status: unsupported}, {fail: 3, status: unsupported, inline: true},
	} {
		frozen, pendingClean, receipt, suspended = false, false, 0, cursor{}
		d := mapVolume(t, blocks)
		prepareJournalHeader(t, d)
		var marks [blocks / 64]uint64
		d.marks = unsafe.Pointer(&marks[0])
		d.deferFlush = true
		marks[0] = 2
		for i := 1024; i < 2054; i++ {
			marks[i/64] |= 1 << (i % 64)
		}
		marks[len(marks)-1] = 1 << 63
		save := marks
		spans := [][2]uint64{{0, 2}, {1024, 1024}, {2048, 6}, {blocks - 1, 1}}
		phase, done, calls := 0, 0, 0
		HostGate = func(g, h, op, pos, n, tag, k uint64) uint64 {
			calls++
			if op == 6 {
				phase++
				if phase == 4 && done != len(spans) {
					t.Fatal("early flush")
				}
				if d.deferFlush {
					if tag != journalMode || k != uint64(phase) {
						t.Fatal("flush order")
					}
					return k
				}
				if tag|k != 0 {
					t.Fatal("detached drain")
				}
				return 0
			}
			if op == 5 && phase == 3 {
				if done >= len(spans) || spans[done] != [2]uint64{pos / block, n / block} || pos%block != 0 || n%block != 0 {
					t.Fatalf("range %d at %d length %d", done, pos, n)
				}
				done++
				if d.deferHomes {
					if tag != homeMode || k != 4 {
						t.Fatal("detached home")
					}
					if tc.inline {
						if done == tc.fail {
							return tc.status
						}
						return 0
					}
					return 100 + uint64(done)
				}
			}
			if tag|k != 0 {
				t.Fatal("unexpected mode")
			}
			return n
		}
		id := dispatch(4, d, volumeBytes)
		for int64(id) > 0 {
			if !frozen || pendingClean || marks != save {
				t.Fatal("premature release")
			}
			d.deferHomes = id == 3 || id > 100
			if id > 100 && done == tc.drain {
				d.deferFlush, d.deferHomes = false, false
			}
			status := uint64(0)
			if id > 100 && done == tc.fail {
				status = tc.status
			}
			previous := id
			id = dispatchReceipt(4, d, volumeBytes, id, status)
			if dispatchReceipt(4, d, volumeBytes, previous, 0) != stale {
				t.Fatal("duplicate")
			}
		}
		if receipt != 0 || suspended != (cursor{}) {
			t.Fatal("live receipt")
		}
		if tc.fail != 0 {
			before := calls
			want := tc.status
			if int64(want) > 0 {
				want = ioError
			}
			if id != want || !frozen || pendingClean || marks != save || done != tc.fail || phase != 3 || dispatch(4, d, volumeBytes) != ioError || calls != before {
				t.Fatalf("lost error %+v %d %d", tc, phase, int64(id))
			}
		} else if id != 0 || frozen || !pendingClean || phase != 5 || marks != [blocks / 64]uint64{} {
			t.Fatalf("terminal %+v %d %d", tc, phase, int64(id))
		}
	}
	next, left := uint64(0), uint64(0)
	HostGate = func(g, h, op, pos, n, tag, k uint64) uint64 { t.Fatal("empty range"); return 0 }
	if (volume{}).writeRanges(&next, &left, true) != 0 {
		t.Fatal("empty")
	}
}
