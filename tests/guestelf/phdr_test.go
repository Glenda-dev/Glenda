package guestelf_test

import (
	"encoding/binary"
	"testing"

	"glenda/services/persona/linux"
	"glenda/services/persona/linux/guest"
)

// Model LLD reserving room for a PT_LOAD that disappears at link time.
// The entry precedes the table so reducing the file-backed LOAD extent
// isolates the PHDR check without invalidating the entry point.
func TestPaddedPHDR(t *testing.T) {
	const (
		base   = 0x400000
		off    = 128
		load   = off + 56
		table  = 2 * 56
		padded = table + 56
		end    = off + padded
	)
	for _, tc := range []struct {
		name                        string
		filesz, memsz, extent, size int
		dirty, valid                bool
	}{
		{"exact", table, table, end, end, false, true},
		{"one slot", padded, padded, end, end, false, true},
		{"two slots", padded + 56, padded + 56, end + 56, end + 56, false, true},
		{"short table", table - 56, table - 56, end, end, false, false},
		{"partial slot", padded - 1, padded - 1, end, end, false, false},
		{"nonzero padding", padded, padded, end, end, true, false},
		{"memory mismatch", padded, table, end, end, false, false},
		{"outside file", padded, padded, end - 1, end - 1, false, false},
		{"outside file-backed load", padded, padded, end - 1, end, false, false},
		{"oversized table", 65576, 65576, off + 65576, off + 65576, false, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			b := make([]byte, tc.size)
			copy(b, "\x7fELF\x02\x01\x01")
			for i, v := range map[int]uint16{16: 3, 18: 183, 20: 1, 24: 64, 32: off, 52: 64, 54: 56, 56: 2,
				off: 6, off + 4: 4, off + 8: off, off + 16: off, off + 48: 8,
				load: 1, load + 4: 5, load + 48: 4096} {
				binary.LittleEndian.PutUint16(b[i:], v)
			}
			for i, v := range map[int]int{off + 32: tc.filesz, off + 40: tc.memsz, load + 32: tc.extent, load + 40: tc.size} {
				binary.LittleEndian.PutUint64(b[i:], uint64(v))
			}
			if tc.dirty {
				b[end-1] = 1
			}
			var g guest.ELF
			rc := plan(b, linux.ARM64, base, &g)
			l := linux.Launch{Machine: linux.ARM64, MainBase: base, StackTop: linux.UserLimit, ExecName: "/x", Args: []string{"x"}, Random: [16]byte{1}}
			h, err := linux.Prepare(l, b, "", nil)
			_, probeErr := linux.Interpreter(b, linux.ARM64, base)
			if (rc == 0) != tc.valid || (err == nil) != tc.valid || (probeErr == nil) != tc.valid {
				t.Fatalf("guest %d, host %v, probe %v", rc, err, probeErr)
			}
			if tc.valid && (g.PHNum != 2 || h.Program.PHNum != 2 || g.PHDR != base+off || h.Program.PHDR != base+off) {
				t.Fatal("incorrect program header address or count")
			}
		})
	}
}
