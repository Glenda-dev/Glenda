//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func TestMountAPI(t *testing.T) {
	r, b := new(ramFS), new(buffer)
	var pin runtime.Pinner
	pin.Pin(r)
	pin.Pin(b)
	defer pin.Unpin()
	var p page
	p[2], p[3], p[21] = uint64(uintptr(unsafe.Pointer(b))), uint64(len(b)), 59
	p[32], p[33] = uint64(uintptr(unsafe.Pointer(r))), 16<<20
	a := &tasks[59]
	flags, epochs, old, mask := mountFlags, mountEpoch, *a, unmounted
	*a = task{cwd: volumeRoot, root: volumeRoot}
	defer func() {
		for j := range a.files {
			a.close(&p, uint64(j))
		}
		mountFlags, mountEpoch, *a, unmounted = flags, epochs, old, mask
	}()
	p.ram()
	check := func(got, want uint64) {
		t.Helper()
		if got != want {
			t.Fatalf("got %d want %d", int64(got), int64(want))
		}
	}
	setting := func(fd uint64, key, value string) uint64 {
		b.text(b.text(0, value), key)
		return p.mount(431, fd, 1, uint64(len(key))<<16|uint64(len(value)))
	}
	b.text(0, "lock")
	check(r.operate(&p, 7, runRoot, 0040755, 4, 0), ramBase+4)
	b.text(0, "tmpfs")
	p[28] = 1
	check(p.mount(430, 5, 1, 0), ^uint64(0))
	p[28] = 0
	check(p.mount(430, 5, 2, 0), invalid)
	check(p.mount(430, 5, 1, 0), 0)
	check(a.control(&p, 0, 1, 0), 1)
	check(p.mount(432, 0, 0, 0), invalid)
	check(p.mount(431, 0xffffffff, 6, 0), invalid)
	check(a.control(&p, 0, 3, 0), 2)
	check(setting(0, "source", "tmpfs"), 0)
	check(setting(0, "source", "tmpfs"), invalid)
	check(setting(0, "mode", "1778"), invalid)
	check(setting(0, "mode", "1700"), 0)
	check(setting(0, "size", "4k"), 0)
	check(setting(0, "unknown", "1"), invalid)
	check(p.mount(431, 0, 6, 0), 0)
	check(p.mount(431, 0, 6, 0), busy)
	check(p.mount(432, 0, 1, 16), invalid)
	check(p.mount(432, 0, 1, 2), 1)
	check(p.mount(432, 0, 1, 0), busy)
	check(a.dup(&p, 1, 2, 0, 0), 2)
	check(a.close(&p, 0), 0)
	check(a.close(&p, 1), 0)
	check(p.mount(442, 2, 4, 4), invalid)
	check(p.mount(442, 2, 4, 0), 0)
	b.text(0, "/run/fail")
	check(p.mount(429, 2, 9, 0), ^uint64(94))
	if p.mounted(lockMount) {
		t.Fatal("premature publication")
	}
	b.text(0, "/run/lock")
	check(p.mount(429, 2, 9, 0), 0)
	check(p.mount(429, 2, 9, 0), invalid)
	check(r.node(lockRoot).mode, 0041700)
	check(mountFlags[lockMount], 6)
	check(p.mount(39, 9, 0, 0), busy)
	check(p.mount(433, 2, 1, 0), 0)
	check(r.node(lockRoot).refs, 2)
	check(a.close(&p, 2), 0)
	check(p.mount(39, 9, 0, 0), busy)
	b.text(0, "item")
	id := r.operate(&p, 7, lockRoot, 0100600, 4, 0)
	check(r.operate(&p, 8, id, 4097, 0, 0), noSpace)
	check(r.operate(&p, 8, id, 4096, 0, 0), 0)
	check(r.operate(&p, 20, id, 0, 0, 0), 0)
	check(p[10], 1)
	check(p[11], 0)
	check(setting(0, "size", "8k"), 0)
	check(setting(0, "mode", "755"), 0)
	b.text(0, "rw")
	check(p.mount(431, 0, 0, 2<<16), 0)
	check(p.mount(431, 0, 7, 0), 0)
	check(r.node(lockRoot).mode, 0041700)
	check(r.operate(&p, 8, id, 4097, 0, 0), 0)
	check(a.close(&p, 0), 0)
	check(r.node(lockRoot).refs, 0)
	b.text(0, "/run/lock")
	check(p.mount(39, 9, 0, 0), 0)
	check(r.quota[0], 0)
	for j := 0; j < 2*len(mountContexts); j++ {
		b.text(0, "tmpfs")
		check(p.mount(430, 5, 1, 0), 0)
		check(p.mount(431, 0, 6, 0), 0)
		check(p.mount(432, 0, 0, 0), 1)
		check(a.close(&p, 1), 0)
		check(a.close(&p, 0), 0)
	}
	for i := range mountContexts {
		check(mountContexts[i].phase, 0)
	}
}

// Exercise the same O_PATH -> fspick -> reconfigure -> mount_setattr
// sequence libmount uses. Only the backing ext4 root stat
// needs a host gate. All mount and fd operations go through Entry.
func TestMountAPIRemount(t *testing.T) {
	r, b, p := new(ramFS), new(buffer), new(page)
	var pin runtime.Pinner
	pin.Pin(r)
	pin.Pin(b)
	pin.Pin(p)
	defer pin.Unpin()
	p[0], p[2], p[3], p[21] = 1, uint64(uintptr(unsafe.Pointer(b))), uint64(len(b)), 60
	p[32], p[33] = uint64(uintptr(unsafe.Pointer(r))), 16<<20
	a := &tasks[60]
	savedMode := ptsMode
	defer func() { ptsMode = savedMode }()
	flags, epochs, old, mask, gate := mountFlags, mountEpoch, *a, unmounted, HostGate
	*a = task{cwd: volumeRoot, root: volumeRoot}
	unmounted = 0
	defer func() {
		for j := range a.files {
			a.close(p, uint64(j))
		}
		mountFlags, mountEpoch, *a, unmounted, HostGate = flags, epochs, old, mask, gate
	}()
	HostGate = func(_, h, op, x, y, z, w uint64) uint64 {

		if h == vfs && op == 4 && x == volumeRoot {
			p[8], p[9] = volumeRoot, 0040755
			return 0
		}
		t.Fatalf("unexpected service %d operation %d", h, op)
		return invalid
	}
	invoke := func(want, op, x, y, z, w uint64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = x, y, z, w
		got := Entry(op, uint64(uintptr(unsafe.Pointer(p))))
		if got != want {
			t.Fatalf("op %d/%d got %d want %d", op, x, int64(got), int64(want))
		}
	}
	set := func(want uint64, key, val string) {
		t.Helper()
		b.text(b.text(0, val), key)
		var pages uint64
		if val == "10%" {
			pages = 101
		}
		invoke(want, 27, 431, 1, 1, pages<<32|uint64(len(key))<<16|uint64(len(val)))
	}
	for i := uint64(0); i < 7; i++ {
		path, _, _, node := mountPoint(i)
		b.text(0, path)
		invoke(0, 1, atCWD, pathOnly|closeExec, uint64(len(path)), 0)
		invoke(1, 27, 433, 0, 0, 0)
		if node == devPts {
			set(invalid, "gid", "42")
			set(0, "gid", "5")
			set(0, "mode", "600")
			if ptsMode != 0020620 {
				t.Fatal("early mode change")
			}
		}
		if i == runMount {
			set(0, "size", "10%")
			set(0, "mode", "755")
		}
		b.text(0, "rw")
		invoke(0, 27, 431, 1, 0, 2<<16)
		invoke(0, 27, 431, 1, 7, 0)
		invoke(0, 27, 442, 0, 14, 0x200001)
		if mountFlags[i] != 14 || mountEpoch != epochs {
			t.Fatalf("remount %d", i)
		}
		invoke(0, 2, 1, 0, 0, 0)
		invoke(0, 2, 0, 0, 0, 0)
	}
	if ptsMode != 0020600 {
		t.Fatal("devpts mode not committed")
	}
	if r.quota[1] != 11 {
		t.Fatalf("quota %d", r.quota[1])
	}
}
