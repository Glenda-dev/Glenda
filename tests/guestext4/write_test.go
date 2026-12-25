package guestext4_test

import (
	"bytes"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"glenda/services/fs/ext4/guest"
	"glenda/tests/internal/fixture"
)

func TestEmptyVolume(t *testing.T) {
	for _, tool := range []string{"mke2fs", "e2fsck", "debugfs", "cp"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("%s unavailable", tool)
		}
	}
	path := filepath.Join(t.TempDir(), "empty.ext4")
	if out, err := exec.Command("mke2fs", "-q", "-t", "ext4", "-b", "4096", "-O", "^orphan_file,^metadata_csum_seed", path, "256M").CombinedOutput(); err != nil {
		t.Fatalf("%v %s", err, out)
	}
	writable(t, path)
}

func TestPersist(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		t.Run(arch, func(t *testing.T) {
			base := filepath.Join("../../target/alpine", arch, "base.ext4")
			if _, err := os.Stat(base); os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("Alpine fixture unavailable")
			}
			writable(t, base)
		})
	}
}

func writable(t *testing.T, base string) {
	path := filepath.Join(t.TempDir(), "copy.ext4")
	if err := exec.Command("cp", "--reflink=auto", base, path).Run(); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(path, 0600); err != nil {
		t.Fatal(err)
	}
	disk, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var marks [8192]byte
	var p [512]uint64
	call := func(op, ino, arg, n, m uint64, b []byte) uint64 {
		t.Helper()
		p[4], p[5], p[6], p[7] = ino, arg, n, m
		p[11], p[12], p[19] = 123456, 654321, 0
		got := guest.CallWritable(op, &p, disk, b, &marks)
		if int64(got) < 0 {
			t.Fatalf("op %d ino %d arg %d n %d returned %d", op, ino, arg, n, int64(got))
		}
		return got
	}
	flush := func() {
		t.Helper()
		file, err := os.OpenFile(path, os.O_WRONLY, 0)
		if err != nil {
			t.Fatal(err)
		}
		for k := range 65536 {
			if marks[k/8]&(1<<(k%8)) == 0 {
				continue
			}
			if _, err := file.WriteAt(disk[k*4096:(k+1)*4096], int64(k*4096)); err != nil {
				t.Fatal(err)
			}
		}
		if err := file.Close(); err != nil {
			t.Fatal(err)
		}
		clear(marks[:])
		if out, err := exec.Command("e2fsck", "-fn", path).CombinedOutput(); err != nil {
			t.Fatalf("fsck %v %s", err, out)
		}
		saved, err := os.Open(path)
		if err != nil {
			t.Fatal(err)
		}
		defer saved.Close()
		chunk := make([]byte, 1<<20)
		for offset := 0; offset < len(disk); offset += len(chunk) {
			if _, err := io.ReadFull(saved, chunk); err != nil || !bytes.Equal(chunk, disk[offset:offset+len(chunk)]) {
				t.Fatal("incomplete bitmap", offset, err)
			}
		}
	}
	if call(1, 0, 0, 0, 0, nil) != 2 {
		t.Fatal("root")
	}
	dir := call(7, 2, 040755, 4, 0, []byte("work"))
	ino := call(7, dir, 0100644, 4, 0, []byte("data"))
	call(10, dir, ino, 4, 0, []byte("link"))
	p[9], p[15], p[16] = 0604, 1234, 2345
	call(13, ino, 31, 0, 0, nil)
	call(4, ino, 0, 0, 0, nil)
	if p[9] != 0100604 || p[15] != 1234 || p[16] != 2345 {
		t.Fatal("metadata update", p[8:19])
	}
	reject := func(op, ino, arg, n, m uint64, name string, errno int64) {
		t.Helper()
		p[4], p[5], p[6], p[7] = ino, arg, n, m
		if got := int64(guest.CallWritable(op, &p, disk, []byte(name), &marks)); got != -errno {
			t.Fatalf("op %d returned %d, want -%d", op, got, errno)
		}
	}
	reject(7, dir, 0100600, 4, 0, "data", 17)
	reject(7, dir, 0100600, 2, 0, "..", 22)
	reject(9, 2, 1, 4, 0, "work", 39)
	reject(11, 2, dir, 4, 4, "workloop", 22)
	reject(6, ino, ^uint64(0), 1, 0, "x", 27)
	reject(12, dir, 0, 1, ^uint64(0), "a", 22)
	reject(14, ino, 2, 6, 0, "user.x", 61)
	p[4], p[5], p[6] = ino, 1, 0
	p[9] = 0604
	if testing.AllocsPerRun(10, func() {
		if guest.CallWritable(13, &p, disk, nil, &marks) != 0 {
			t.Fatal("chmod failed")
		}
	}) != 0 {
		t.Fatal("allocated on mutation")
	}
	call(12, dir, 0, 4, 4, []byte("softdata"))
	text := bytes.Repeat([]byte("x"), 128)
	call(12, dir, 0, 4, 128, append([]byte("long"), text...))
	want := make([]byte, 0)
	for j := 0; j < 7; j++ {
		pos := j*16384 + 4090
		want = append(want, make([]byte, pos-len(want))...)
		want = append(want, text...)
		if call(6, ino, uint64(pos), 128, 0, text) != 128 {
			t.Fatal("short write")
		}
	}

	call(14, ino, 1, 6, 5, []byte("user.ahello"))
	call(14, ino, 1, 6, 4, []byte("user.btest"))
	call(14, ino, 2, 6, 6, []byte("user.aworld!"))
	buf := make([]byte, 32)
	copy(buf, "user.a")
	if call(15, ino, 0, 6, 32, buf) != 6 || string(buf[:6]) != "world!" {
		t.Fatal("getxattr")
	}
	if call(16, ino, 0, 0, 32, buf) != 14 || string(buf[:14]) != "user.a\x00user.b\x00" {
		t.Fatal("listxattr")
	}
	call(4, ino, 0, 0, 0, nil)
	if p[11] != 123456 || p[12] != 654321 || p[13] != 2 {
		t.Fatal("metadata", p[8:19])
	}
	flush()
	got, err := exec.Command("debugfs", "-R", "cat /work/link", path).Output()
	if err != nil || !bytes.Equal(got, want) {
		t.Fatal("sparse content", err, len(got))
	}
	attrs, err := exec.Command("debugfs", "-R", "ea_list /work/data", path).Output()
	if err != nil || !bytes.Contains(attrs, []byte("world!")) || !bytes.Contains(attrs, []byte("test")) {
		t.Fatal("ea_list", string(attrs), err)
	}
	call(17, ino, 0, 6, 0, []byte("user.a"))
	call(8, ino, 4100, 0, 0, nil)
	call(8, ino, 8192, 0, 0, nil)
	flush()
	got, err = exec.Command("debugfs", "-R", "cat /work/data", path).Output()
	if err != nil || !bytes.Equal(got, append(want[:4100], make([]byte, 4092)...)) {
		t.Fatal("truncate", err, len(got))
	}

	other := call(7, 2, 040700, 5, 0, []byte("other"))
	call(7, other, 0100600, 3, 0, []byte("dst"))
	call(11, dir, other, 4, 3, []byte("datadst"))
	if call(2, other, 0, 3, 0, []byte("dst")) != ino {
		t.Fatal("rename replacement")
	}
	call(9, dir, 0, 4, 0, []byte("link"))
	call(9, dir, 0, 4, 0, []byte("long"))
	call(9, dir, 0, 4, 0, []byte("soft"))
	call(11, 2, other, 4, 3, []byte("worksub"))
	if call(2, dir, 0, 2, 0, []byte("..")) != other {
		t.Fatal("parent")
	}
	flush()
	call(9, other, 1, 3, 0, []byte("sub"))
	call(9, other, 0, 3, 0, []byte("dst"))
	call(9, 2, 1, 5, 0, []byte("other"))
	wide := call(7, 2, 040755, 4, 0, []byte("wide"))
	for k := range 20 {
		name := bytes.Repeat([]byte{byte('a' + k)}, 255)
		call(7, wide, 0100600, 255, 0, name)
	}
	call(4, wide, 0, 0, 0, nil)
	if p[10] != 8192 {
		t.Fatal("directory did not grow")
	}
	flush()
}
