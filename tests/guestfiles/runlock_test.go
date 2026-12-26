//go:build !glendaguest

package guestfiles_test

import (
	"bytes"
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

// Exercise the actual unix-files -> views protocol through the host gates.
func TestNestedRunLock(t *testing.T) {
	s := setup(t, 243, nil)
	mem := make([]byte, 16<<20)
	var pin runtime.Pinner
	pin.Pin(&mem[0])
	t.Cleanup(pin.Unpin)
	s.p[32], s.p[33] = uint64(uintptr(unsafe.Pointer(&mem[0]))), uint64(len(mem))
	mount := func(want int64, flags uint64) {
		t.Helper()
		copy(s.buf, "/run/locktmpfs")
		s.check(want, 27, 40, 9, 5, flags)
	}
	unmount := func(want int64, path string) {
		t.Helper()
		s.check(want, 27, 39, uint64(copy(s.buf, path)), 0, 0)
	}
	stat := func(path string) uint64 {
		t.Helper()
		s.path(0, 8, cwd, 0, path)
		return s.p[8]
	}
	read := func(path string) []byte {
		t.Helper()
		s.path(3, 1, cwd, 0, path)
		n := s.call(3, 3, 8192, 0, 0)
		if n <= 0 {
			t.Fatalf("read %s: %d", path, n)
		}
		s.check(0, 2, 3, 0, 0, 0)
		return s.buf[:n]
	}
	checkDir := func(want uint64) {
		t.Helper()
		s.path(3, 1, cwd, 0, "/run")
		count := 0
		for {
			n := s.call(6, 3, 512, 0, 0)
			if n == 0 {
				break
			}
			if n < 20 {
				t.Fatalf("getdents %d", n)
			}
			if bytes.Equal(bytes.TrimRight(s.buf[19:n], "\x00"), []byte("lock")) {
				count++
				if binary.LittleEndian.Uint64(s.buf) != want || s.buf[18] != 4 {
					t.Fatal("wrong lock directory entry")
				}
			}
		}
		s.check(0, 2, 3, 0, 0, 0)
		if count != 1 {
			t.Fatal("missing or duplicated lock directory")
		}
	}
	run := stat("/run")
	mount(-2, 0)
	copy(s.buf, "lock")
	if s.call(47, run, 0100644, 4, 0) <= 0 {
		t.Fatal("create regular lock")
	}
	mount(-20, 0)
	copy(s.buf, "lock")
	s.check(0, 49, run, 0, 4, 0)
	if s.call(47, run, 0040755, 4, 0) <= 0 {
		t.Fatal("mkdir lock")
	}
	original := stat("/run/lock")
	checkDir(original)
	s.path(3, 1, cwd, 0x42, "/run/lock/old")
	s.check(0, 2, 3, 0, 0, 0)
	old := stat("/run/lock/old")
	s.p[28] = 1000
	mount(-1, 0)
	s.p[28] = 0
	mount(0, 14)
	mount(-16, 0)
	root := stat("/run/lock")
	if root == original || stat("/run/lock/..") != run {
		t.Fatal("incorrect crossing")
	}
	checkDir(root)
	s.path(-2, 8, cwd, 0, "/run/lock/old")
	if !bytes.Contains(read("/proc/self/mountinfo"), []byte("10 6 0:10 / /run/lock rw,nosuid,nodev,noexec - tmpfs tmpfs rw\n")) ||
		!bytes.Contains(read("/proc/mounts"), []byte("tmpfs /run/lock tmpfs rw,nosuid,nodev,noexec 0 0\n")) {
		t.Fatal("nested mount missing from views")
	}
	unmount(-16, "/run")
	copy(s.buf, "lock")
	s.check(-16, 49, run, 1, 4, 0)
	copy(s.buf, "lockother")
	s.check(-16, 51, run, run, 4, 5)
	copy(s.buf, "other")
	if s.call(47, run, 0040755, 5, 0) <= 0 {
		t.Fatal("mkdir other")
	}
	copy(s.buf, "otherlock")
	s.check(-16, 51, run, run, 5, 4)
	s.path(3, 1, cwd, 0x42, "/run/lock/new")
	unmount(-16, "/run/lock")
	s.check(0, 2, 3, 0, 0, 0)
	file := stat("/run/lock/new")
	copy(s.buf, "newalias")
	s.check(-18, 51, root, run, 3, 5)
	copy(s.buf, "alias")
	s.check(-18, 50, run, file, 5, 0)
	copy(s.buf, "/run/lock")
	s.check(0, 12, 9, 0, 0, 0)
	unmount(-16, "/run/lock")
	s.check(10, 13, 4096, 0, 0, 0)
	if string(s.buf[:10]) != "/run/lock\x00" {
		t.Fatal("wrong getcwd")
	}
	copy(s.buf, "..")
	s.check(0, 12, 2, 0, 0, 0)
	mount(0, 33)
	s.path(-30, 1, cwd, 0x42, "/run/lock/denied")
	s.path(3, 1, cwd, 0x42, "/run/sibling")
	s.check(0, 2, 3, 0, 0, 0)
	unmount(0, "/run/lock")
	if stat("/run/lock") != original || stat("/run/lock/old") != old {
		t.Fatal("covered subtree lost")
	}
	checkDir(original)
	if bytes.Contains(read("/proc/self/mountinfo"), []byte(" /run/lock ")) {
		t.Fatal("stale mount")
	}
	mount(0, 0)
	s.path(-2, 8, cwd, 0, "/run/lock/new")
	stat("/run/sibling")
	unmount(0, "/run/lock")
	unmount(-22, "/run/lock")
}
