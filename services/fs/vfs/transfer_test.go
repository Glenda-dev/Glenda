//go:build !glendaguest

package vfs

import (
	"encoding/binary"
	"testing"
)

func encodeTable(rows ...row) []byte {
	b := make([]byte, headerSize)
	copy(b, "GEO2")
	binary.LittleEndian.PutUint32(b[4:], uint32(len(rows)))
	b[8] = 0x34
	for _, f := range rows {
		var err error
		b, err = binary.Append(b, binary.LittleEndian, f)
		if err != nil {
			panic(err)
		}
	}
	return b
}
func TestDecodeDescriptions(t *testing.T) {
	first := row{FD: 3, First: 3, Generation: 672, Inode: 33, Offset: 4098, Start: 1, End: 12}
	alias := first
	alias.FD = 5
	separate := row{FD: 8, First: 8, Generation: 672, Inode: 33, Offset: 1, Start: 12, End: 14}
	valid := encodeTable(first, alias, separate)
	got, err := decodeFiles(valid)
	if err != nil || len(got.files) != 3 || len(got.held) != 1 || got.held[0].References != 2 ||
		got.files[3] != got.files[5] || got.files[8] == got.files[3] || got.files[5].refs != 2 {
		t.Fatal(got, err)
	}
	got.files[3].offset++
	if got.files[5].offset != 4099 || got.files[8].offset != 1 {
		t.Fatal("lost description aliasing")
	}
	for n := 0; n < len(valid); n++ {
		if ValidTransfer(valid[:n]) {
			t.Fatal("accepted truncation", n)
		}
	}
	if ValidTransfer(append(valid, 0)) {
		t.Fatal("accepted trailing data")
	}
	for name, change := range map[string]func(*row, *row, *row){
		"unknown alias":        func(a, b, c *row) { b.First = 4 },
		"different cursor":     func(a, b, c *row) { b.Offset++ },
		"different generation": func(a, b, c *row) { c.Generation++ },
		"orphan mismatch":      func(a, b, c *row) { c.Unlinked = 1 },
		"unknown flag":         func(a, b, c *row) { c.Unlinked = 2 },
		"overlapping locks":    func(a, b, c *row) { c.Start-- },
		"empty lock":           func(a, b, c *row) { c.End = c.Start },
		"alias of alias":       func(a, b, c *row) { *c = *b; c.FD = 8; c.First = 5 },
		"duplicate":            func(a, b, c *row) { *b = *a },
		"reordered":            func(a, b, c *row) { *a, *b = *b, *a },
		"reserved inode":       func(a, b, c *row) { c.Inode = 11 },
		"outside profile":      func(a, b, c *row) { c.Inode = 65537 },
		"offset overflow":      func(a, b, c *row) { c.Offset = 1 << 63 },
	} {
		a, b, c := first, alias, separate
		change(&a, &b, &c)
		if ValidTransfer(encodeTable(a, b, c)) {
			t.Errorf("accepted %s", name)
		}
	}
}
func FuzzDescriptionTable(f *testing.F) {
	f.Add(encodeTable(row{FD: 3, First: 3, Inode: 32}))
	f.Add(encodeTable())
	f.Fuzz(func(t *testing.T, b []byte) {
		out, err := decodeFiles(b)
		if err == nil && (len(b) != TransferBytes(len(out.files)) || len(out.files) > maxFDs) {
			t.Fatal("inconsistent FD count")
		}
	})
}
