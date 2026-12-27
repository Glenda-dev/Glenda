//go:build linux && !glendaguest

package guestjournal_test

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"

	ext "glenda/services/fs/ext4/guest"
	storage "glenda/services/storage/storage/guest"
)

// Map sparse files privately so this exercises the actual 64-bit geometry
// and transfer addresses without allocating an entire build volume in RAM.
func TestBuildVolumes(t *testing.T) {
	if testing.Short() {
		t.Skip("large-volume integration")
	}
	for _, tool := range []string{"mke2fs", "e2fsck", "debugfs"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skip(tool)
		}
	}
	for _, profile := range []struct {
		size       string
		mib, table int
	}{
		{"512M", 512, 69}, {"768M", 768, 101}, {"1G", 1024, 133}, {"2G", 2048, 261},
		{"4G", 4096, 517}, {"6G", 6144, 773}, {"8G", 8192, 1029},
	} {
		size := profile.size
		t.Run(size, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "build.ext4")
			if b, err := exec.Command("mke2fs", "-q", "-b", "4096", "-t", "ext4", "-J", "size=16", "-G", "2", "-i", "16384", "-E", "lazy_itable_init=0,lazy_journal_init=0", "-O", "^orphan_file,^metadata_csum_seed", path, size).CombinedOutput(); err != nil {
				t.Fatalf("%v %s", err, b)
			}
			disk, err := os.OpenFile(path, os.O_RDWR, 0)
			if err != nil {
				t.Fatal(err)
			}
			defer disk.Close()
			data, err := syscall.Mmap(int(disk.Fd()), 0, profile.mib<<20, syscall.PROT_READ|syscall.PROT_WRITE, syscall.MAP_PRIVATE)
			if err != nil {
				t.Fatal(err)
			}
			defer syscall.Munmap(data)
			d := driver{t: t, memory: data, disk: disk}
			storage.HostGate = d.gate
			defer func() { storage.HostGate = nil }()
			marks := make([]byte, len(data)/(block*8))
			if int64(storage.CallVolume(1, 55, data, marks[1:])) != -14 || int64(ext.CallVolume(1, new([512]uint64), data, nil, marks[1:])) != -14 {
				t.Fatal("short bitmap")
			}
			journal := func(op uint64) {
				t.Helper()
				if r := int64(storage.CallVolume(op, 55, data, marks)); r != 0 {
					t.Fatalf("journal op %d: %d", op, r)
				}
			}
			var p [512]uint64
			call := func(op, ino, arg uint64, b []byte) uint64 {
				t.Helper()
				p[4], p[5], p[6], p[19] = ino, arg, uint64(len(b)), 1750000000
				r := ext.CallVolume(op, &p, data, b, marks)
				if int64(r) < 0 {
					t.Fatalf("ext4 op %d: %d", op, int64(r))
				}
				return r
			}
			// A displaced journal must fail before any recovery I/O.
			at := profile.table*block + 7*256 + 60
			data[at] ^= 1
			if r := int64(storage.CallVolume(1, 55, data, marks)); r != -95 || d.calls != 0 {
				t.Fatalf("relocated journal: status %d calls %d", r, d.calls)
			}
			data[at] ^= 1
			journal(1)
			if call(1, 0, 0, nil) != 2 || call(18, 2, 0, nil) != 0 || p[13] != uint64(len(data))/16384 {
				t.Fatal("wrong mount geometry")
			}
			file := call(7, 2, 0100644, []byte("result"))
			if call(6, file, 0, []byte("Glenda")) != 6 {
				t.Fatal("write")
			}
			journal(2)
			fsck(t, path)
			if b, err := exec.Command("debugfs", "-R", "cat /result", path).Output(); err != nil || !bytes.Equal(b, []byte("Glenda")) {
				t.Fatal("readback", err)
			}
		})
	}
}
