package view

import (
	"encoding/binary"
	"testing"
)

func TestReadOnlyDirectory(t *testing.T) {
	var p Provider
	command := func(code uint64, args ...uint64) [8]uint64 {
		t.Helper()
		var w [32]uint64
		copy(w[:], args)
		for i := 8; i < len(w); i++ {
			w[i] = ^uint64(0)
		}
		if got := p.Dispatch(&w); got != code {
			t.Fatalf("dispatch %v returned %d, want %d", args, got, code)
		}
		if [16]uint64(w[16:]) != [16]uint64{} || code != 0 && [8]uint64(w[8:]) != [8]uint64{} {
			t.Fatalf("uninitialized reply %v", w)
		}
		return [8]uint64(w[8:])
	}
	command(Denied, 1, 101, 102)
	command(Invalid, 0, 101, 102, 1, 103, 1, 8192, 8)
	command(Invalid, 0, 101, 102, 1, 103, 1, 8192, 4)
	command(0, 0, 101, 102, 1, 103, 1, 8192, 7)
	command(0, 0, 101, 102, 1, 103, 1, 8192, 7)
	command(Conflict, 0, 101, 102, 1, 103, 1, 8192, 1)
	command(Denied, 1, 101, 101)
	command(Denied, 3, 104, 102)
	command(Invalid, 1, 101, 102, 2)
	command(Invalid, 2, 101, 102, 1, 0, 42)
	if got := command(0, 1, 101, 102); got != [8]uint64{103, 1, 1, 3} {
		t.Fatal(got)
	}
	for i, s := range []string{"virtio-blk", "virtio-net", "console"} {
		item := uint64(i) + 1
		got := command(0, 2, 101, 102, 1, item-1)
		size := uint64(0)
		if i == 0 {
			size = 8192
		}
		if [4]uint64(got[:4]) != [4]uint64{item, 1, item, size} {
			t.Fatal(got)
		}
		var name, want [32]byte
		copy(want[:], s)
		for j := 0; j < 4; j++ {
			binary.LittleEndian.PutUint64(name[8*j:], got[4+j])
		}
		if name != want {
			t.Fatal(name)
		}
	}
	if end := command(0, 2, 101, 102, 1, ^uint64(0)); end != [8]uint64{} {
		t.Fatal(end)
	}
	command(0, 0, 101, 102, 2, 103, 1, 0, 4)
	command(Stale, 2, 101, 102, 1, 2)
	command(Stale, 0, 101, 102, 1, 103, 1, 8192, 7)
	if got := command(0, 2, 101, 102, 2, 0); got[0] != 3 || got[1] != 2 {
		t.Fatal(got)
	}
	command(0, 3, 101, 102)
	command(Closed, 1, 101, 102)
	command(Closed, 0, 101, 102, 3, 103, 1, 8192, 7)
}
