package guestext4_test

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"glenda/services/fs/ext4/guest"
	"glenda/tests/internal/fixture"
)

func TestAlpine(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		t.Run(arch, func(t *testing.T) {
			path := filepath.Join("../../target/alpine", arch, "base.ext4")
			disk, err := os.ReadFile(path)
			if os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("Alpine fixture unavailable")
			}
			if err != nil {
				t.Fatal(err)
			}
			verify(t, path, disk)
		})
	}
}

func verify(t *testing.T, path string, disk []byte) {
	var page [512]uint64
	call := func(op uint64, b []byte) uint64 {
		t.Helper()
		result := guest.Call(op, &page, disk, b)
		if int64(result) < 0 {
			t.Fatalf("op %d inode %d returned %d", op, page[4], int64(result))
		}
		return result
	}
	if call(1, nil) != 2 || page[9]&0xf000 != 0x4000 {
		t.Fatal("root")
	}
	lookup := func(parent uint64, name string) uint64 {
		t.Helper()
		page[4], page[6] = parent, uint64(len(name))
		return call(2, []byte(name))
	}
	bin := lookup(2, "bin")
	sh := lookup(bin, "sh")
	buf := make([]byte, 128)
	page[4], page[5], page[6] = sh, 0, 128
	if page[9]&0xf000 != 0xa000 || string(buf[:call(3, buf)]) != "/bin/busybox" {
		t.Fatal("fast link")
	}
	busy := lookup(bin, "busybox")
	want, err := exec.Command("debugfs", "-R", "cat /bin/busybox", path).Output()
	if err != nil {
		t.Fatal(err)
	}
	page[4] = busy
	if call(4, nil) != 0 || page[9] != 0100755 || page[10] != uint64(len(want)) {
		t.Fatalf("stat %v", page[8:19])
	}
	buf = make([]byte, 8193)
	page[6] = ^uint64(0)
	for off := 0; ; {
		page[5] = uint64(off)
		got := call(3, buf)
		if got == 0 {
			if off != len(want) {
				t.Fatal("early EOF")
			}
			break
		}
		if !bytes.Equal(buf[:got], want[off:off+int(got)]) {
			t.Fatal("read mismatch", off)
		}
		off += int(got)
	}
	page[4], page[5] = bin, 0
	seen := map[string]uint64{}
	for {
		n := call(5, buf)
		if n == 0 {
			break
		}
		if page[7] <= page[5] {
			t.Fatal("stale cookie")
		}
		seen[string(buf[:n])] = page[8]
		page[5] = page[7]
	}
	if seen["."] != bin || seen[".."] != 2 || seen["busybox"] != busy || seen["sh"] != sh {
		t.Fatal(seen)
	}
	page[6] = 3
	if int64(guest.Call(2, &page, disk, []byte("xxx"))) != -2 {
		t.Fatal("missing name")
	}
	if testing.AllocsPerRun(100, func() { guest.Call(4, &page, disk, nil) }) != 0 {
		t.Fatal("stat allocated")
	}
	for _, pos := range []int{1024 + 56, 1024 + 58, 1024 + 96, 2044, 4096 + 8} {
		disk[pos] ^= 1
		if int64(guest.Call(1, &page, disk, nil)) >= 0 {
			t.Fatalf("accepted corruption at %d", pos)
		}
		disk[pos] ^= 1
	}
}
