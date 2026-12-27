//go:build !glendaguest

package guest_test

import (
	"bytes"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"

	ext4 "glenda/services/fs/ext4/guest"
	"glenda/services/storage/blockcache"
	storage "glenda/services/storage/storage/guest"
)

func createDisk(t *testing.T) *os.File {
	return formatDisk(t, "size=16")
}

func formatDisk(t *testing.T, journal string) *os.File {
	t.Helper()
	for _, tool := range []string{"mke2fs", "e2fsck"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skipf("need %s", tool)
		}
	}
	tmp := t.TempDir()
	dir := filepath.Join(tmp, "seed")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "original"), bytes.Repeat([]byte("a"), 8192), 0600); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(tmp, "volume.raw")
	if log, err := exec.Command("mke2fs", "-F", "-q", "-t", "ext4", "-b4096", "-N65536", "-G2", "-J", journal, "-O", "^orphan_file,^metadata_csum_seed", "-E", "lazy_itable_init=0,lazy_journal_init=0", "-d", dir, path, "224M").CombinedOutput(); err != nil {
		t.Fatalf("format: %v %s", err, log)
	}
	f, err := os.OpenFile(path, os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { f.Close() })
	return f
}

func checkDisk(t *testing.T, f *os.File) {
	t.Helper()
	if log, err := exec.Command("e2fsck", "-fn", f.Name()).CombinedOutput(); err != nil {
		t.Fatalf("offline disk check: %v %s", err, log)
	}
}
func mountDisk(t *testing.T, d blockcache.Device, retained []ext4.OpenInode) (*blockcache.Window, *storage.Journal, *ext4.Paged) {
	t.Helper()
	w := blockcache.New(d)
	j, err := storage.Recover(w)
	if err != nil {
		t.Fatalf("recover: %v", err)
	}
	m, err := ext4.MountPaged(w, retained)
	if err != nil {
		t.Fatalf("mount: %v", err)
	}
	return w, j, m
}
func leaf(t *testing.T, m *ext4.Paged, op, n, off uint64, b []byte) uint64 {
	t.Helper()
	p := [512]uint64{4: n, 5: off, 6: uint64(len(b)), 19: 1700000000}
	r, err := m.Call(op, &p, b)
	if err != nil {
		t.Fatalf("leaf %d inode %d: %v", op, n, err)
	}
	return r
}
func TestPagedOrphan(t *testing.T) {
	f := createDisk(t)
	w, j, m := mountDisk(t, f, nil)
	n := leaf(t, m, 2, 2, 0, []byte("original"))
	leaf(t, m, 19, n, 0, nil)
	leaf(t, m, 9, 2, 0, []byte("original"))
	id, err := m.Held(n)
	if err != nil || !id.Unlinked || id.References != 1 {
		t.Fatal(id, err)
	}
	if err = j.Checkpoint(true); err == nil {
		t.Fatal("unmounted with outstanding orphan")
	}
	if err = j.Checkpoint(false); err != nil {
		t.Fatal(err)
	}
	if n := w.Resident(); n > 64 {
		t.Fatalf("unexpected full scan: %d pages", n)
	}
	w = blockcache.New(f)
	j, err = storage.Recover(w)
	if err != nil {
		t.Fatal(err)
	}
	wrong := id
	wrong.Generation++
	for _, items := range [][]ext4.OpenInode{nil, {wrong}, {id, id}} {
		if _, err = ext4.MountPaged(w, items); err == nil {
			t.Fatal("invalid orphan transfer accepted")
		}
	}
	m, err = ext4.MountPaged(w, []ext4.OpenInode{id})
	if err != nil {
		t.Fatal(err)
	}
	if got := leaf(t, m, 6, n, 4087, []byte("across-the-block")); got != 16 {
		t.Fatal(got)
	}
	buf := make([]byte, 16)
	if got := leaf(t, m, 3, n, 4087, buf); got != 16 || string(buf) != "across-the-block" {
		t.Fatal(got, buf)
	}
	leaf(t, m, 20, n, 0, nil)
	if _, err = m.Held(n); !errors.Is(err, syscall.EBADF) {
		t.Fatal(err)
	}
	if err = j.Checkpoint(true); err != nil {
		t.Fatal(err)
	}
	checkDisk(t, f)
}

type shortDisk struct {
	*os.File
	writes int
}

func (d *shortDisk) WriteAt(b []byte, at int64) (int, error) {
	d.writes++
	if d.writes == 2 {
		return len(b) - 1, nil
	}
	return d.File.WriteAt(b, at)
}
func TestPagedLostWrite(t *testing.T) {
	f := createDisk(t)
	bad := &shortDisk{File: f}
	_, j, m := mountDisk(t, bad, nil)
	n := leaf(t, m, 2, 2, 0, []byte("original"))
	leaf(t, m, 6, n, 32, []byte("wrong"))
	if err := j.Checkpoint(true); !errors.Is(err, io.ErrShortWrite) {
		t.Fatal(err)
	}
	if err := j.Checkpoint(true); !errors.Is(err, io.ErrShortWrite) || bad.writes != 2 {
		t.Fatal(err, bad.writes)
	}
	if _, err := m.Call(3, &[512]uint64{4: n, 6: 1}, make([]byte, 1)); !errors.Is(err, io.ErrShortWrite) {
		t.Fatal(err)
	}
	_, j, m = mountDisk(t, f, nil)
	buf := make([]byte, 5)
	if got := leaf(t, m, 3, n, 32, buf); got != 5 || string(buf) != "aaaaa" {
		t.Fatal(got, buf)
	}
	if err := j.Checkpoint(true); err != nil {
		t.Fatal(err)
	}
	checkDisk(t, f)
}

// The device completed the barrier but the client did not receive its
// reply. No caller can infer durability from a missing acknowledgement.
type lostBarrier struct {
	*os.File
	fail, seen int
}

func (d *lostBarrier) Sync() error {
	if err := d.File.Sync(); err != nil {
		return err
	}
	d.seen++
	if d.seen == d.fail {
		return io.ErrClosedPipe
	}
	return nil
}
func TestPagedRecoveryBarriers(t *testing.T) {
	for cut := 1; cut <= 6; cut++ {
		f := createDisk(t)
		bad := &lostBarrier{File: f, fail: cut}
		_, j, m := mountDisk(t, bad, nil)
		n := leaf(t, m, 2, 2, 0, []byte("original"))
		leaf(t, m, 6, n, 4094, []byte("changed"))
		if err := j.Checkpoint(true); !errors.Is(err, io.ErrClosedPipe) || bad.seen != cut {
			t.Fatal(cut, err, bad.seen)
		}
		if err := j.Checkpoint(true); !errors.Is(err, io.ErrClosedPipe) || bad.seen != cut {
			t.Fatal(cut, err, bad.seen)
		}
		_, j, m = mountDisk(t, f, nil)
		want := "aaaaaaa"
		if cut >= 3 {
			want = "changed"
		}
		buf := make([]byte, len(want))
		if got := leaf(t, m, 3, n, 4094, buf); got != uint64(len(buf)) || string(buf) != want {
			t.Fatal(cut, got, buf)
		}
		if err := j.Checkpoint(true); err != nil {
			t.Fatal(cut, err)
		}
		checkDisk(t, f)
	}
}

func TestPagedRelocatedJournal(t *testing.T) {
	f := formatDisk(t, "size=16,location=10000")
	w, j, m := mountDisk(t, f, nil)
	n := leaf(t, m, 2, 2, 0, []byte("original"))
	leaf(t, m, 6, n, 0, []byte("new"))
	if err := j.Checkpoint(true); err != nil {
		t.Fatal(err)
	}
	checkDisk(t, f)
	if w.Resident() > 64 {
		t.Fatal("unexpected metadata scan")
	}
	var addr [4]byte
	if _, err := f.ReadAt(addr[:], 1024+288); err != nil || addr != ([4]byte{0x10, 0x27, 0, 0}) {
		t.Fatal("relocation", addr, err)
	}
	addr[0]++
	if _, err := f.WriteAt(addr[:], 33*4096+7*256+60); err != nil {
		t.Fatal(err)
	}
	if _, err := storage.Recover(blockcache.New(f)); !errors.Is(err, syscall.EOPNOTSUPP) {
		t.Fatal("changed extent", err)
	}
}
