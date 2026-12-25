//go:build !glendaguest

package guestjournal_test

import (
	"bytes"
	"encoding/binary"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	ext "glenda/services/fs/ext4/guest"
	storage "glenda/services/storage/storage/guest"
	"glenda/tests/internal/fixture"
)

const (
	block = 4096
	js    = 32801 * block
)

type driver struct {
	t           testing.TB
	memory      []byte
	path        string
	disk        *os.File
	marks       [8192]byte
	calls, fail int
	commit      bool
}

func (d *driver) gate(g, h, op, a, b, c, e uint64) uint64 {
	if g != 55 || h != 6 || a%block != 0 || b%block != 0 || b > 4<<20 || a+b > uint64(len(d.memory)) {
		d.t.Fatalf("bad transfer %d %d %d", op, a, b)
	}
	d.calls++
	if d.calls == d.fail {
		return ^uint64(4)
	}
	data := d.memory[a : a+b]
	var err error
	switch op {
	case 4:
		_, err = d.disk.ReadAt(data, int64(a))
	case 5:
		_, err = d.disk.WriteAt(data, int64(a))
		if a > js && a < js+4096*block && binary.BigEndian.Uint32(data[4:]) == 2 {
			d.commit = true
		}
	case 6:
		err = d.disk.Sync()
	default:
		d.t.Fatalf("bad driver op %d", op)
	}
	if err != nil {
		d.t.Fatal(err)
	}
	return 0
}

func clone(t testing.TB, src, dst string) {
	t.Helper()
	if err := exec.Command("cp", "--reflink=auto", src, dst).Run(); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(dst, 0600); err != nil {
		t.Fatal(err)
	}
}

func (d *driver) load() {
	d.t.Helper()
	if _, err := d.disk.ReadAt(d.memory, 0); err != nil {
		d.t.Fatal(err)
	}
	d.calls = 0
	clear(d.marks[:])
}
func (d *driver) run(op uint64) int64 { return int64(storage.Call(op, 55, d.memory, &d.marks)) }
func (d *driver) ext(op, ino, off uint64, b []byte) int64 {
	var p [512]uint64
	p[4], p[5], p[6], p[19] = ino, off, uint64(len(b)), 1750000000
	return int64(ext.CallWritable(op, &p, d.memory, b, &d.marks))
}

func fsck(t testing.TB, path string) {
	t.Helper()
	if out, err := exec.Command("e2fsck", "-fn", path).CombinedOutput(); err != nil {
		t.Fatalf("fsck %v %s", err, out)
	}
}

func makeBase(t testing.TB) string {
	for _, tool := range []string{"cp", "mke2fs", "e2fsck", "debugfs"} {
		if _, err := exec.LookPath(tool); err != nil {
			t.Skip(tool)
		}
	}
	path := filepath.Join(t.TempDir(), "base.ext4")
	if out, err := exec.Command("mke2fs", "-q", "-t", "ext4", "-b", "4096", "-O", "^orphan_file,^metadata_csum_seed", path, "256M").CombinedOutput(); err != nil {
		t.Fatalf("%v %s", err, out)
	}
	return path
}

func newDriver(t testing.TB, base string) *driver {
	d := &driver{t: t, memory: make([]byte, 256<<20), path: filepath.Join(t.TempDir(), "copy.ext4")}
	clone(t, base, d.path)
	var err error
	d.disk, err = os.OpenFile(d.path, os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { storage.HostGate = nil; d.disk.Close() })
	storage.HostGate = d.gate
	d.load()
	if got := d.run(1); got != 0 {
		t.Fatal("mount journal", got)
	}
	return d
}

func (d *driver) change(data []byte) {
	d.t.Helper()
	ino := d.ext(7, 2, 0100644, []byte("sentinel"))
	if ino <= 0 {
		d.t.Fatal("create", ino)
	}
	if got := d.ext(6, uint64(ino), 0, data); got != int64(len(data)) {
		d.t.Fatal("write", got)
	}
}

func checkContent(t testing.TB, path string, data []byte) {
	t.Helper()
	got, err := exec.Command("debugfs", "-R", "cat /sentinel", path).Output()
	if err != nil || !bytes.Equal(got, data) {
		t.Fatal("debugfs mismatch", err, len(got), len(data))
	}
}

func TestCrash(t *testing.T) {
	d := newDriver(t, makeBase(t))
	data := append([]byte{0xc0, 0x3b, 0x39, 0x98}, bytes.Repeat([]byte("payload"), 800)...)
	checked := false
	for fail := 1; fail < 60; fail++ {
		d.commit = false
		d.change(data)
		if d.run(3) != 0 || d.calls != 0 {
			t.Fatal("unexpected small checkpoint")
		}
		d.fail = fail
		got := d.run(2)
		if got == 0 {
			if d.calls+1 != fail {
				t.Fatal("unexpected success", fail)
			}
			break
		}
		if got != -5 || d.run(2) != -5 {
			t.Fatal("did not freeze", fail, got)
		}
		want := d.commit
		if want && !checked {
			independent := filepath.Join(t.TempDir(), "independent.ext4")
			clone(t, d.path, independent)
			if out, err := exec.Command("e2fsck", "-p", independent).CombinedOutput(); err != nil {
				t.Fatalf("external replay: %v %s", err, out)
			}
			fsck(t, independent)
			checkContent(t, independent, data)
			checked = true
		}
		d.fail = 0
		d.load()
		if got := d.run(1); got != 0 {
			t.Fatal("recover", fail, got)
		}
		fsck(t, d.path)
		d.load()
		if d.run(1) != 0 || d.calls != 0 {
			t.Fatal("repeated recovery", fail)
		}
		seen := d.ext(2, 2, 0, []byte("sentinel"))
		if want {
			if seen < 0 {
				t.Fatal("committed name missing", fail)
			}
			checkContent(t, d.path, data)
			if d.ext(9, 2, 0, []byte("sentinel")) != 0 || d.run(2) != 0 {
				t.Fatal("cleanup")
			}
			d.load()
		} else if seen != -2 {
			t.Fatal("partial publication", fail, seen)
		}
	}
	if !checked {
		t.Fatal("commit record never written")
	}
	fsck(t, d.path)
	checkContent(t, d.path, data)
}

func TestAlpine(t *testing.T) {
	for _, arch := range fixture.Arches(t) {
		t.Run(arch, func(t *testing.T) {
			base := filepath.Join("../../target/alpine", arch, "base.ext4")
			if _, err := os.Stat(base); os.IsNotExist(err) && os.Getenv("GLENDA_REQUIRE_ALPINE") != "1" {
				t.Skip("Alpine fixture unavailable")
			}
			d := newDriver(t, base)
			data := bytes.Repeat([]byte("sentinel"), 1024)
			d.change(data)
			if got := d.run(2); got != 0 {
				t.Fatal(got)
			}
			fsck(t, d.path)
			checkContent(t, d.path, data)
		})
	}
}

// The largest transaction fills nine descriptors and spans multiple driver
// requests. Hold after commit, reject a forged home block without any I/O,
// then interrupt the first replay checkpoint and replay again.
func TestFullJournal(t *testing.T) {
	d := newDriver(t, makeBase(t))
	for j := 1; j <= 4085; j++ {
		d.marks[j/8] |= 1 << (j & 7)
	}
	if d.run(2) != -27 || d.calls != 0 {
		t.Fatal("oversized transaction touched disk")
	}
	d.marks[4085/8] &^= 1 << (4085 & 7)
	original := storage.HostGate
	storage.HostGate = func(g, h, op, a, b, c, e uint64) uint64 {
		if d.commit && op == 5 {
			return ^uint64(4)
		}
		return original(g, h, op, a, b, c, e)
	}
	if got := d.run(3); got != -5 || !d.commit {
		t.Fatal("auto checkpoint", got)
	}
	storage.HostGate = original
	d.load()
	if binary.BigEndian.Uint32(d.memory[js+4095*block+4:]) != 2 {
		t.Fatal("last journal slot")
	}
	independent := filepath.Join(t.TempDir(), "independent.ext4")
	clone(t, d.path, independent)
	if out, err := exec.Command("e2fsck", "-p", independent).CombinedOutput(); err != nil {
		t.Fatalf("external replay: %v %s", err, out)
	}
	fsck(t, independent)
	binary.BigEndian.PutUint32(d.memory[js+block+36:], 32801)
	if got := d.run(1); got != -117 || d.calls != 0 {
		t.Fatal("accepted journal as home block", got)
	}
	d.load()
	d.fail = 2
	if d.run(1) != -5 {
		t.Fatal("recovery fault not propagated")
	}
	d.load()
	d.fail = 0
	if got := d.run(1); got != 0 {
		t.Fatal("retry recovery", got)
	}
	fsck(t, d.path)
	if d.marks != [8192]byte{} {
		t.Fatal("stale marks after recovery")
	}
}

func BenchmarkSync4K(b *testing.B) {
	d := newDriver(b, makeBase(b))
	data := make([]byte, block)
	d.change(data)
	if d.run(2) != 0 {
		b.Fatal("initial sync")
	}
	ino := d.ext(2, 2, 0, []byte("sentinel"))
	if ino <= 0 {
		b.Fatal("lookup", ino)
	}
	d.calls = 0
	flushes := 0
	storage.HostGate = func(g, h, op, a, n, c, e uint64) uint64 {
		if op == 6 {
			flushes++
		}
		return d.gate(g, h, op, a, n, c, e)
	}
	b.SetBytes(block)
	for b.Loop() {
		data[0]++
		if d.ext(6, uint64(ino), 0, data) != block || d.run(2) != 0 {
			b.Fatal("write/sync")
		}
	}
	b.ReportMetric(float64(d.calls)/float64(b.N), "calls/op")
	b.ReportMetric(float64(flushes)/float64(b.N), "syncs/op")
	fsck(b, d.path)
	checkContent(b, d.path, data)
}
