//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestStatMountToken(t *testing.T) {
	var p page
	r := new(ramFS)
	var pin runtime.Pinner
	pin.Pin(r)
	defer pin.Unpin()
	p[32], p[33] = uint64(uintptr(unsafe.Pointer(r))), uint64(unsafe.Sizeof(*r))
	p.ram()
	r.nodes[0].mode, r.nodes[0].volumeID = 0041777, lockRoot
	saved := mountEpoch
	defer func() { mountEpoch = saved }()
	for i := range mountEpoch {
		mountEpoch[i] = uint32(i + 2)
	}
	for _, tc := range []struct {
		node, id uint64
		root     bool
	}{
		{volumeRoot, 1, true}, {40, 1, false},
		{procRoot, 2, true}, {procTaskComm | 7<<16, 2, false}, {procRandom, 2, false},
		{procFDLink | 5<<16 | 4<<24, 2, false}, {sysRoot, 3, true}, {sysRXBytes, 3, false},
		{devRoot, 4, true}, {devNull, 4, false}, {devPts, 5, true}, {ptsSlave | 3<<16, 5, false},
		{runRoot, 6, true}, {shmRoot, 7, true}, {tmpRoot, 8, true}, {lockRoot, 10, true},
		{bound | volumeRoot, 9, true}, {bound | 55, 9, false},
	} {
		want := tc.id | (tc.id+2)<<9
		if tc.root {
			want |= 1 << 8
		}
		if got := p.mountToken(tc.node, statMount, 0); got != want {
			t.Errorf("inode %#x: token %#x want %#x", tc.node, got, want)
		}
		if p.mountToken(tc.node, 0, 0) != 0 || p.mountToken(tc.node, statMount, noEntry) != noEntry {
			t.Fatal("non-stat or failed lookup returned a mount token")
		}
	}
}
