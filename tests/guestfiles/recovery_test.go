package guestfiles_test

import (
	"encoding/binary"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	ext4 "glenda/services/fs/ext4/guest"
)

// Check that the durable orphan metadata alone is sufficient for recovery.
// Only marked blocks survive each simulated checkpoint.
func TestOrphanReplay(t *testing.T) {
	for _, tool := range []string{"e2fsck", "mke2fs"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skip(tool + " unavailable")
		}
	}
	path := filepath.Join(t.TempDir(), "replay.ext4")
	if out, err := exec.Command("mke2fs", "-q", "-t", "ext4", "-b", "4096", "-O", "^orphan_file,^metadata_csum_seed", path, "256M").CombinedOutput(); err != nil {
		t.Fatalf("%v %s", err, out)
	}
	disk, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var page [512]uint64
	var marks [8192]byte
	page[19] = 1750000000
	call := func(op, inode, arg uint64, data []byte) uint64 {
		t.Helper()
		page[4], page[5], page[6] = inode, arg, uint64(len(data))
		r := ext4.CallWritable(op, &page, disk, data, &marks)
		if int64(r) < 0 {
			t.Fatalf("op %d inode %d returned %d", op, inode, int64(r))
		}
		return r
	}
	save := func() {
		t.Helper()
		f, err := os.OpenFile(path, os.O_RDWR, 0)
		if err != nil {
			t.Fatal(err)
		}
		defer f.Close()
		for k := range 65536 {
			if marks[k/8]&(1<<(k%8)) == 0 {
				continue
			}
			if _, err := f.WriteAt(disk[k*4096:(k+1)*4096], int64(k*4096)); err != nil {
				t.Fatal(err)
			}
		}
		clear(marks[:])
	}
	call(1, 2, 0, nil)
	call(18, 2, 0, nil)
	blocks, free := page[11], page[14]
	for _, name := range []string{"first", "second"} {
		num := call(7, 2, 0100600, []byte(name))
		call(19, num, 0, nil)
		call(6, num, 0, []byte("contents"))
		call(9, 2, 0, []byte(name))
		call(6, num, 8192, []byte("post-unlink write"))
		call(4, num, 0, nil)
		if page[13] != 0 {
			t.Fatal("nonzero links")
		}
	}
	save()
	disk, err = os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if binary.LittleEndian.Uint32(disk[1256:]) == 0 {
		t.Fatal("missing orphan list")
	}
	if int64(ext4.Call(1, &page, disk, nil)) != -117 {
		t.Fatal("readonly recovery accepted")
	}
	call(1, 2, 0, nil)
	call(18, 2, 0, nil)
	if page[11] != blocks || page[14] != free || binary.LittleEndian.Uint32(disk[1256:]) != 0 {
		t.Fatal("incomplete recovery")
	}
	save()
	if out, err := exec.Command("e2fsck", "-fn", path).CombinedOutput(); err != nil {
		t.Fatalf("%v %s", err, out)
	}
}
