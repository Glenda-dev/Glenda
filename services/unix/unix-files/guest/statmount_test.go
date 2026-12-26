//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestMountQuery(t *testing.T) {
	var p page
	b := new(buffer)
	ram := new(ramFS)
	var pin runtime.Pinner
	for _, obj := range []any{&p, b, ram} {
		pin.Pin(obj)
	}
	defer pin.Unpin()
	p[0], p[2], p[3], p[21], p[28] = 1, uint64(uintptr(unsafe.Pointer(b))), uint64(len(b)), 1, 65534
	p[32], p[33] = uint64(uintptr(unsafe.Pointer(ram))), uint64(unsafe.Sizeof(*ram))
	p.ram()
	ram.nodes[0].mode, ram.nodes[0].volumeID = 0041777, lockRoot
	epochs, link, old, unmount, task1, owner := mountEpoch, linkMount, tmpMounted, unmounted, tasks[1], tableOwner[1]
	defer func() {
		mountEpoch, linkMount, tmpMounted, unmounted, tasks[1], tableOwner[1] = epochs, link, old, unmount, task1, owner
	}()
	tableOwner[1] = 0
	tasks[1].root, tasks[1].cwd = volumeRoot, volumeRoot
	tmpMounted, unmounted = true, 0
	linkMount.target, linkMount.length = 88, 4095
	for i := range linkMount.path {
		linkMount.path[i] = 'z'
	}
	for i := range mountEpoch {
		mountEpoch[i] = uint32(11 - i)
	}
	call := func(op, id, cursor, reverse uint64) uint64 {
		p[4], p[5], p[6], p[7] = op, id, cursor, reverse
		return Entry(27, uint64(uintptr(unsafe.Pointer(&p))))
	}
	all := ^uint64(0)
	if n := call(458, all, 0, 0); n != 10 {
		t.Fatal(n)
	}
	for i := uint64(0); i < 10; i++ {
		if b.load64(i*8) != mountUnique(10-i) {
			t.Fatal("epoch order")
		}
	}
	if call(458, mountUnique(4), 0, 1) != 2 || b.load64(0) != mountUnique(5) || b.load64(8) != mountUnique(7) {
		t.Fatal("dev children")
	}
	if call(458, mountUnique(6), 0, 0) != 1 || b.load64(0) != mountUnique(10) {
		t.Fatal("run child")
	}
	if call(458, mountUnique(1), 0, 0) != 9 || call(458, mountUnique(4), mountUnique(7), 0) != 1 || b.load64(0) != mountUnique(5) {
		t.Fatal("cursor")
	}
	ram.quota[3], ram.mountMode[3], ram.nodes[3].mode = 512, 0750, 0040700
	if call(457, mountUnique(8), 0, 0) != 0 || !b.matches(896, 896+p[15], "size=2048k,mode=750") {
		t.Fatal("tmpfs options")
	}
	ram.quota[3], ram.mountMode[3] = 0, 0
	if call(457, mountUnique(8), 0, 0) != 0 || !b.matches(896, 896+p[15], "mode=0") {
		t.Fatal("tmpfs zero mode")
	}
	id := mountUnique(9)
	if call(457, id, 0, 0) != 0 || p[8] != mountUnique(1) || p[9] != 1 || p[11] != 0xef53 || p[14] != 4095 || b[1152+4094] != 'z' {
		t.Fatal("bind metadata")
	}
	mountEpoch[9]++
	if call(457, id, 0, 0) != noEntry || call(458, id, 0, 0) != noEntry {
		t.Fatal("stale identity")
	}
	unmounted |= 1 << 7
	if call(457, mountUnique(8), 0, 0) != noEntry || call(458, all, 0, 0) != 9 {
		t.Fatal("unmounted")
	}
	tasks[1].root = 77
	if call(457, mountUnique(1), 0, 0) != ^uint64(0) || call(458, all, 0, 0) != ^uint64(0) {
		t.Fatal("chroot leak")
	}
}
