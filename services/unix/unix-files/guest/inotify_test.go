//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

func notifyCalls(t *testing.T) (*buffer, func(int64, uint64, uint64, uint64, uint64, uint64)) {
	t.Helper()
	var pin runtime.Pinner
	t.Cleanup(pin.Unpin)
	b, r, p := new(buffer), new(ramFS), new(page)
	pin.Pin(b)
	pin.Pin(r)
	pin.Pin(p)
	p[0], p[2], p[3], p[21] = 1, uint64(uintptr(unsafe.Pointer(b))), 8192, 60
	p[32], p[33] = uint64(uintptr(unsafe.Pointer(r))), 16<<20
	call := func(want int64, op, a, x, c, d uint64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = a, x, c, d
		got := int64(Entry(op, uint64(uintptr(unsafe.Pointer(p)))))
		if got != want {
			t.Fatalf("op %d (%d %d %d %d) got %d want %d", op, a, x, c, d, got, want)
		}
	}
	call(-22, 34, 0, notifyTag|26, 1, 0)
	call(3, 34, 0, notifyTag|26, nonblock|closeExec, 0)
	t.Cleanup(func() { tasks[60].root, tasks[60].cwd = 2, 2; call(0, 16, 0, 0, 0, 0) })
	tasks[60].root, tasks[60].cwd = runRoot, runRoot
	return b, call
}

func TestNotifyNamespace(t *testing.T) {
	b, call := notifyCalls(t)
	call(1, 11, 3, 1, 0, 0)
	call(-11, 3, 3, 32, 0, 0)
	copy(b[:], "/")
	call(1, 34, 3, notifyTag|27, 0x3ca, 1)
	call(4, 35, 0, 0, 0, 0)
	b.store64(0, edge|1)
	b.store64(8, 99)
	call(0, 36, 4, 1, 3, 0)
	call(0, 21, 3, 1, 0, 0)
	copy(b[:], "a")
	call(5, 1, atCWD, create|2, 1, 0600)
	call(1, 37, 4, 8, 0, 0)
	call(0, 37, 4, 8, 0, 0)
	call(-22, 3, 3, 31, 0, 0)
	call(32, 3, 3, 32, 0, 0)
	if b.load64(0) != 1|0x100<<32 || b[16] != 'a' || b[17] != 0 {
		t.Fatal("create")
	}
	copy(b[:], "a")
	call(2, 34, 3, notifyTag|27, 6, 1)
	copy(b[:], "a")
	call(-17, 34, 3, notifyTag|27, 6|0x10000000, 1)
	call(1, 4, 5, 1, 0, 0)
	call(1, 37, 4, 8, 0, 0)
	call(48, 3, 3, 256, 0, 0)
	if b.load64(0) != 2|2<<32 || b.load64(16) != 1|2<<32 || b[32] != 'a' {
		t.Fatal("file and parent")
	}
	copy(b[:], "ab")
	call(0, 51, runRoot, runRoot, 1, 1)
	call(0, 2, 5, 0, 0, 0)
	call(96, 3, 3, 256, 0, 0)
	if b.load64(0) != 1|0x40<<32 || b.load64(32) != 1|0x80<<32 || b.load64(8) != b.load64(40) || uint32(b.load64(8)) == 0 || b.load64(64) != 1|8<<32 || b[80] != 'b' {
		t.Fatal("move pair or close")
	}
	copy(b[:], "b")
	call(0, 49, runRoot, 0, 1, 0)
	call(64, 3, 3, 256, 0, 0)
	if b.load64(0) != 1|0x200<<32 || b.load64(32) != 2|4<<32 || b.load64(48) != 2|inIgnored<<32 {
		t.Fatal("unlink")
	}
	call(-22, 34, 3, notifyTag|28, 2, 0)
	call(5, 10, 3, 0, 0, 0)
	call(0, 2, 3, 0, 0, 0)
	call(0, 34, 5, notifyTag|28, 1, 0)
	call(16, 3, 5, 16, 0, 0)
	if b.load64(0) != 1|inIgnored<<32 {
		t.Fatal("ignored")
	}
	call(0, 2, 5, 0, 0, 0)
	if watchCount != 0 {
		t.Fatal("leaked watch")
	}
}

func TestNotifyOverflow(t *testing.T) {
	var q notifier
	for i := uint64(1); i <= 40; i++ {
		q.push(i, 2, 0, &emptyName)
	}
	if q.count != 33 || q.events[32].mask != inOverflow || q.events[32].wd != 0xffffffff || q.events[0].wd != 1 {
		t.Fatal("overflow overwrote unread events")
	}
}

func TestNotifyLastLink(t *testing.T) {
	b, call := notifyCalls(t)
	copy(b[:], "a")
	call(4, 1, atCWD, create|2, 1, 0600)
	copy(b[:], "a")
	call(5, 1, atCWD, 2, 1, 0)
	call(6, 10, 4, 0, 0, 0)
	node := objects[tasks[60].files[4].index].inode
	copy(b[:], "a")
	call(1, 34, 3, notifyTag|27, 0x40a, 1)
	copy(b[:], "b")
	call(int64(node), 50, runRoot, node, 1, 0)
	copy(b[:], "a")
	call(0, 49, runRoot, 0, 1, 0)
	call(-11, 3, 3, 256, 0, 0)
	if delayedWatches != 0 {
		t.Fatal("still linked")
	}
	copy(b[:], "b")
	call(0, 49, runRoot, 0, 1, 0)
	if delayedWatches != 1 {
		t.Fatal("unlinked but open")
	}
	call(-11, 3, 3, 256, 0, 0)
	call(0, 2, 4, 0, 0, 0)
	call(-11, 3, 3, 256, 0, 0)
	call(1, 4, 6, 1, 0, 0)
	call(0, 2, 6, 0, 0, 0)
	call(32, 3, 3, 256, 0, 0)
	if b.load64(0) != 1|2<<32 || b.load64(16) != 1|8<<32 {
		t.Fatal("open write or close")
	}
	call(0, 2, 5, 0, 0, 0)
	call(48, 3, 3, 256, 0, 0)
	if b.load64(0) != 1|8<<32 || b.load64(16) != 1|0x400<<32 || b.load64(32) != 1|inIgnored<<32 {
		t.Fatal("last close ordering")
	}
	if watchCount != 0 || delayedWatches != 0 {
		t.Fatal("stale watch")
	}
	copy(b[:], "a")
	call(4, 1, atCWD, create|2, 1, 0600)
	if objects[tasks[60].files[4].index].inode != node {
		t.Fatal("expected reused tmpfs slot")
	}
	call(1, 4, 4, 1, 0, 0)
	call(-11, 3, 3, 256, 0, 0)
}

func TestNotifyModes(t *testing.T) {
	b, call := notifyCalls(t)
	copy(b[:], "/")
	call(1, 34, 3, notifyTag|27, 0x80000100, 1)
	copy(b[:], "x")
	call(4, 1, atCWD, create|2, 1, 0600)
	call(0, 22, 3, 0x541b, 4, 0)
	if uint32(b.load64(0)) != 48 {
		t.Fatal("pending bytes")
	}
	call(48, 3, 3, 256, 0, 0)
	if b.load64(0) != 1|0x100<<32 || b.load64(32) != 1|inIgnored<<32 {
		t.Fatal("oneshot removal")
	}
	call(0, 2, 4, 0, 0, 0)
	copy(b[:], "x")
	call(-20, 34, 3, notifyTag|27, 0x1000002, 1)
	copy(b[:], "x")
	call(2, 34, 3, notifyTag|27, 6, 1)
	call(-22, 34, 3, notifyTag|27, 0x30000006, 1)
	call(0, 15, 0, 0, 0, 0)
	call(-9, 34, 3, notifyTag|28, 2, 0)
	if watchCount != 0 {
		t.Fatal("exec leak")
	}
}
