//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

const (
	currentPos = ^uint64(0)
	pair34     = uint64(3 | 4<<32)
)

func rangeFiles(t *testing.T) (*task, *page, *description, *description) {
	t.Helper()
	var task task
	var p page
	var pin runtime.Pinner
	b := new(buffer)
	pin.Pin(b)
	p[2], p[3] = uint64(uintptr(unsafe.Pointer(b))), 8192
	task.files[3].index = 1
	task.files[4].index = 2
	oldA, oldB, gate, flags := objects[1], objects[2], HostGate, mountFlags
	t.Cleanup(func() {
		objects[1], objects[2], HostGate, mountFlags = oldA, oldB, gate, flags
		pin.Unpin()
	})
	objects[1] = description{kind: regular, inode: 17, offset: 11}
	objects[2] = description{kind: regular, inode: 18, offset: 97, flags: 1}
	return &task, &p, &objects[1], &objects[2]
}

func TestRangeProgress(t *testing.T) {
	f, p, src, dst := rangeFiles(t)
	// A failed or short destination transfer must not consume all the read bytes.
	for _, progress := range []uint64{noSpace, 0, 3, 7} {
		for mode := 0; mode < 4; mode++ {
			src.offset, dst.offset = 11, 97
			a, b := currentPos, currentPos
			if mode&1 != 0 {
				a = 11
			}
			if mode&2 != 0 {
				b = 97
			}
			calls := 0
			HostGate = func(_, h, op, id, off, n, last uint64) uint64 {
				calls++
				if h != vfs || last != 0 {
					t.Fatal("wrong authority")
				}
				if calls == 1 && op == 3 && id == 17 && off == 11 && n == p[3] {
					p.data()[0] = 42
					return 7
				}
				if calls == 2 && op == 6 && id == 18 && off == 97 && n == 7 && p.data()[0] == 42 {
					return progress
				}
				t.Fatal("unexpected provider operation")
				return ioError
			}
			if got := f.copyRange(p, pair34, a, b, 1<<30); got != progress || calls != 2 {
				t.Fatalf("unexpected transfer %d", got)
			}
			x, y := uint64(11), uint64(97)
			if int64(progress) > 0 {
				if a == currentPos {
					x += progress
				}
				if b == currentPos {
					y += progress
				}
				if p[8] != dst.inode || p[9] != 97 {
					t.Fatal("mapping refresh coordinates")
				}
			}
			if src.offset != x || dst.offset != y {
				t.Fatalf("position mode %d, progress %d", mode, int64(progress))
			}
		}
	}
}

func TestRangeBoundaries(t *testing.T) {
	f, p, src, dst := rangeFiles(t)
	HostGate = func(_, h, op, id, _, _, _ uint64) uint64 {
		if h != vfs || op != 4 || id != 17 {
			t.Fatal("unexpected read or write")
		}
		p[10] = 65536
		return 0
	}
	if f.copyRange(p, pair34|1<<61, 0, 0, 1) != badFD {
		t.Fatal("wide descriptor")
	}
	mountFlags[0] = 1
	if f.copyRange(p, pair34, 0, 0, 1) != readOnly {
		t.Fatal("read-only volume")
	}
	mountFlags[0] = 0
	dst.inode = src.inode | bound
	if f.copyRange(p, pair34, 0, 16384, 16385) != invalid {
		t.Fatal("bind alias overlap past first loan")
	}
	if f.copyRange(p, pair34, 65536, 65536, 1) != 0 {
		t.Fatal("EOF")
	}
	if src.offset != 11 || dst.offset != 97 {
		t.Fatal("error moved offset")
	}
}

func TestRangeTempVolumes(t *testing.T) {
	f, p, src, dst := rangeFiles(t)
	var pin runtime.Pinner
	defer pin.Unpin()
	ram := new(ramFS)
	pin.Pin(ram)
	p[32], p[33] = uint64(uintptr(unsafe.Pointer(ram))), 16<<20
	p.ram()
	src.inode, dst.inode = ramBase+4, ramBase+5
	ram.nodes[4] = ramNode{mode: 0100600, volumeID: runRoot}
	ram.nodes[5] = ramNode{mode: 0100600, volumeID: shmRoot}
	if f.copyRange(p, pair34, 0, 0, 1) != crossDevice {
		t.Fatal("different tmpfs mounts")
	}
	ram.nodes[5].volumeID = runRoot
	p.data()[0] = 71
	if ram.operate(p, 6, src.inode, 0, 1, 0) != 1 {
		t.Fatal("seed")
	}
	if f.copyRange(p, pair34, 0, 0, 1) != 1 {
		t.Fatal("failed tmpfs copy")
	}
	p.data()[0] = 0
	if ram.operate(p, 3, dst.inode, 0, 1, 0) != 1 || p.data()[0] != 71 {
		t.Fatal("bad tmpfs contents")
	}
	if f.copyRange(p, pair34, 0, 16<<20, 1) != noSpace {
		t.Fatal("ignored tmpfs limit")
	}
}
