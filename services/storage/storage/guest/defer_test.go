//go:build linux && !glendaguest && (amd64 || arm64 || riscv64 || loong64)

package guest

import (
	"testing"
	"unsafe"
)

func TestOnlyCleanMountedBarrierMayDetach(t *testing.T) {
	old, blocked, pending := HostGate, frozen, pendingClean
	defer func() { HostGate, frozen, pendingClean = old, blocked, pending }()
	for _, tc := range []struct {
		mode    uint64
		dirty   bool
		enabled bool
		fail    bool
	}{
		{4, false, true, false}, {4, false, false, false},
		{2, false, true, false}, {4, true, true, false},
		{4, false, true, true},
	} {
		frozen, pendingClean = false, false
		d := mapVolume(t, blocks)
		prepareJournalHeader(t, d)
		var marks [blocks / 64]uint64
		d.marks = unsafe.Pointer(&marks[0])
		d.deferFlush = tc.enabled
		if tc.dirty {
			marks[0] = 1
		}
		allow := tc.mode == 4 && !tc.dirty && tc.enabled
		calls := 0
		HostGate = func(g, h, op, off, n, c, e uint64) uint64 {
			calls++
			if g != 55 || h != 6 || e != 0 || (c != 0) != allow {
				t.Fatalf("invalid barrier permission %+v", tc)
			}
			if allow {
				if c != 0x31464c47 || op != 6 || off|n != 0 {
					t.Fatal("detached data")
				}
				if tc.fail {
					return ioError
				}
				return 27
			}
			if tc.dirty && op != 4 {
				t.Fatal("journal order")
			}
			if tc.dirty {
				return ioError
			}
			return 0
		}
		want := uint64(0)
		if allow {
			want = 27
		}
		if tc.fail || tc.dirty {
			want = ioError
		}
		if got := dispatch(tc.mode, d, volumeBytes); got != want || calls != 1 || frozen != (want == ioError) || pendingClean {
			t.Fatalf("%+v got=%d calls=%d frozen=%t pending=%t", tc, int64(got), calls, frozen, pendingClean)
		}
	}
}
