//go:build !glendaguest

package guestjournal_test

import (
	"bytes"
	"encoding/binary"
	"hash/crc32"
	"testing"
)

// Package managers replace an open file, then fsync its parent directory.
// The journal must preserve the live orphan until last close, or replay it
// and let ext4 reclaim the validated chain if that close never arrives.
func TestMountedOrphan(t *testing.T) {
	base := makeBase(t)
	for _, reboot := range []bool{false, true} {
		name := "close"
		if reboot {
			name = "reboot"
		}
		t.Run(name, func(t *testing.T) {
			d := newDriver(t, base)
			if d.ext(1, 0, 0, nil) != 2 {
				t.Fatal("mount ext4")
			}
			contents := []byte("still readable")
			d.change(contents)
			ino := d.ext(2, 2, 0, []byte("sentinel"))
			if ino < 12 || d.ext(19, uint64(ino), 0, nil) != 0 || d.ext(9, 2, 0, []byte("sentinel")) != 0 {
				t.Fatal("hold and unlink", ino)
			}
			head := func() uint32 { return binary.LittleEndian.Uint32(d.memory[1024+232:]) }
			if head() != uint32(ino) {
				t.Fatal("missing orphan", head())
			}
			if got := d.run(4); got != 0 {
				t.Fatal("fsync directory", got)
			}
			checkMountedState(t, d, true)
			if d.run(2) >= 0 {
				t.Fatal("clean unmount accepted an open orphan")
			}
			buf := make([]byte, len(contents))
			if d.ext(3, uint64(ino), 0, buf) != int64(len(buf)) || !bytes.Equal(buf, contents) {
				t.Fatal("orphan read")
			}
			// A second checkpoint must accept both the old orphan head from
			// disk and the new version in memory.
			if d.ext(6, uint64(ino), 0, []byte("new")) != 3 || d.run(4) != 0 {
				t.Fatal("checkpoint with previous orphan")
			}
			if reboot {
				d.load()
				if d.run(1) != 0 || d.ext(1, 0, 0, nil) != 2 {
					t.Fatal("reload orphan")
				}
			} else if d.ext(20, uint64(ino), 0, nil) != 0 {
				t.Fatal("release orphan")
			}
			if head() != 0 || d.ext(2, 2, 0, []byte("sentinel")) != -2 || d.run(2) != 0 {
				t.Fatal("finish orphan")
			}
			fsck(t, d.path)
		})
	}
}

func TestRejectOrphanHead(t *testing.T) {
	d := newDriver(t, makeBase(t))
	for _, head := range []uint32{1, 2, 8, 11, 65537, 0xffffffff} {
		binary.LittleEndian.PutUint32(d.memory[1024+232:], head)
		sum := ^crc32.Checksum(d.memory[1024:2044], crc32.MakeTable(crc32.Castagnoli))
		binary.LittleEndian.PutUint32(d.memory[2044:], sum)
		before := d.calls
		if d.run(4) >= 0 || d.calls != before {
			t.Fatal("invalid orphan head admitted", head)
		}
	}
}
