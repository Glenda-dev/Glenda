//go:build !glendaguest

package guestjournal_test

import (
	"bytes"
	"encoding/binary"
	"hash/crc32"
	"testing"

	storage "glenda/services/storage/storage/guest"
)

// The mounted image stays usable by ext4. Only the recovery bit and its
// checksum may differ on the device.
func checkSuper(t testing.TB, memory, disk []byte, recovery bool) {
	t.Helper()
	const flags, checksum = 1024 + 96, 1024 + 1020
	want := bytes.Clone(memory[:block])
	if want[flags]&4 != 0 {
		t.Fatal("recovery bit set in memory")
	}
	sum := func() uint32 { return ^crc32.Checksum(want[1024:checksum], crc32.MakeTable(crc32.Castagnoli)) }
	if binary.LittleEndian.Uint32(want[checksum:]) != sum() {
		t.Fatal("bad in-memory superblock checksum")
	}
	if recovery {
		want[flags] |= 4
		binary.LittleEndian.PutUint32(want[checksum:], sum())
	}
	if !bytes.Equal(disk, want) {
		t.Fatalf("unexpected disk superblock, want recovery=%v", recovery)
	}
}

func checkMountedState(t testing.TB, d *driver, recovery bool) {
	t.Helper()
	buf := make([]byte, block)
	if _, err := d.disk.ReadAt(buf, 0); err != nil {
		t.Fatal(err)
	}
	checkSuper(t, d.memory, buf, recovery)
	if _, err := d.disk.ReadAt(buf, js); err != nil {
		t.Fatal(err)
	}
	if binary.BigEndian.Uint32(buf[28:]) != 0 || !bytes.Equal(buf, d.memory[js:js+block]) || d.marks != [8192]byte{} {
		t.Fatal("journal or dirty marks still active")
	}
}

func TestMountedSync(t *testing.T) {
	base := makeBase(t)
	for _, end := range []string{"reboot", "dirty", "empty", "failedFlush"} {
		t.Run(end, func(t *testing.T) {
			d := newDriver(t, base)
			var writes, flushes, superReads, superWrites int
			storage.HostGate = func(g, h, op, a, n, c, e uint64) uint64 {
				switch op {
				case 4:
					if a == 0 && n == block {
						superReads++
					}
				case 5:
					if a == 0 {
						superWrites++
					}
					writes += int(n / block)
				case 6:
					flushes++
				}
				return d.gate(g, h, op, a, n, c, e)
			}
			data := make([]byte, block)
			d.change(data)
			ino := d.ext(2, 2, 0, []byte("sentinel"))
			if ino <= 0 {
				t.Fatal("lookup", ino)
			}
			overwrite := func() {
				data[0]++
				if d.ext(6, uint64(ino), 0, data) != block {
					t.Fatal("overwrite")
				}
			}
			for i := 0; i < 3; i++ {
				if i > 0 {
					overwrite()
				}
				flushes, superReads, superWrites = 0, 0, 0
				if got := d.run(4); got != 0 || flushes != 5 {
					t.Fatalf("sync %d result=%d flushes=%d", i, got, flushes)
				}
				// Only the first sync needs to set the flag before checkpointing.
				wantWrites := 1
				if i == 0 {
					wantWrites++
				}
				if superReads != 1 || superWrites != wantWrites {
					t.Fatalf("sync %d superblock reads=%d writes=%d", i, superReads, superWrites)
				}
				checkMountedState(t, d, true)
				writes, flushes = 0, 0
				if got := d.run(4); got != 0 || writes != 0 || flushes != 1 {
					t.Fatalf("empty sync result=%d writes=%d flushes=%d", got, writes, flushes)
				}
				checkMountedState(t, d, true)
			}
			writes, flushes = 0, 0
			switch end {
			case "reboot":
				d.load()
				if got := d.run(1); got != 0 || writes != 1 || flushes != 1 {
					t.Fatalf("reboot result=%d writes=%d flushes=%d", got, writes, flushes)
				}
			case "dirty":
				overwrite()
				if got := d.run(2); got != 0 || flushes != 6 {
					t.Fatalf("dirty close result=%d flushes=%d", got, flushes)
				}
			case "empty":
				if got := d.run(2); got != 0 || writes != 1 || flushes != 1 {
					t.Fatalf("empty close result=%d writes=%d flushes=%d", got, writes, flushes)
				}
			case "failedFlush":
				d.fail = d.calls + 2
				if got := d.run(2); got != -5 || writes != 1 || flushes != 1 {
					t.Fatalf("failed close result=%d writes=%d flushes=%d", got, writes, flushes)
				}
				calls := d.calls
				for _, op := range []uint64{2, 3, 4} {
					if got := d.run(op); got != -5 || d.calls != calls {
						t.Fatalf("not frozen op=%d result=%d", op, got)
					}
				}
				d.fail = 0
			}
			checkMountedState(t, d, false)
			d.load()
			if got := d.run(1); got != 0 || d.calls != 0 {
				t.Fatalf("clean reboot result=%d calls=%d", got, d.calls)
			}
			fsck(t, d.path)
			checkContent(t, d.path, data)
		})
	}
}

func BenchmarkMountedSync4K(b *testing.B) {
	d := newDriver(b, makeBase(b))
	data := make([]byte, block)
	d.change(data)
	if d.run(4) != 0 {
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
		if d.ext(6, uint64(ino), 0, data) != block || d.run(4) != 0 {
			b.Fatal("write/sync")
		}
	}
	b.ReportMetric(float64(d.calls)/float64(b.N), "calls/op")
	b.ReportMetric(float64(flushes)/float64(b.N), "syncs/op")
	if d.run(2) != 0 {
		b.Fatal("close")
	}
	fsck(b, d.path)
	checkContent(b, d.path, data)
}
