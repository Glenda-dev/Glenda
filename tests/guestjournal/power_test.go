//go:build !glendaguest

package guestjournal_test

import (
	"bytes"
	"encoding/binary"
	"math/rand"
	"testing"

	storage "glenda/services/storage/storage/guest"
)

// Record each atomic block of a real transaction, then cut power at each
// boundary. A flush makes the entire previous batch durable. Any subset of
// the following batch might reach media first, including the last write alone.
func TestPowerCuts(t *testing.T) {
	base := makeBase(t)
	t.Run("close", func(t *testing.T) { testPowerCuts(t, base, 2) })
	t.Run("mounted", func(t *testing.T) { testPowerCuts(t, base, 4) })
}

func testPowerCuts(t *testing.T, base string, op uint64) {
	d := newDriver(t, base)
	d.change(bytes.Repeat([]byte{1}, 9*block))
	if d.run(2) != 0 {
		t.Fatal("seed")
	}
	ino := d.ext(2, 2, 0, []byte("sentinel"))
	if ino <= 0 {
		t.Fatal("lookup", ino)
	}
	// Leave a stale commit in the slot about to be reused.
	overwrite := func(value byte) {
		data := bytes.Repeat([]byte{value}, 9*block)
		binary.BigEndian.PutUint32(data, 0xc03b3998)
		if d.ext(6, uint64(ino), 0, data) != int64(len(data)) {
			t.Fatal("overwrite")
		}
	}
	overwrite(2)
	if d.run(op) != 0 {
		t.Fatal("seed overwrite")
	}
	// Recovery must restore the clean in-memory form of the old
	// superblock, even when the previous sync left recovery set on disk.
	oldSuper := bytes.Clone(d.memory[:block])
	overwrite(3)

	type write struct {
		pos    uint64
		data   []byte // nil denotes a completed flush
		commit bool
	}
	var events []write
	before := make(map[uint64][]byte)
	storage.HostGate = func(g, h, op, a, n, c, e uint64) uint64 {
		switch op {
		case 4:
			return d.gate(g, h, op, a, n, c, e)
		case 5:
			for p := a; p < a+n; p += block {
				if before[p] == nil {
					before[p] = make([]byte, block)
					if _, err := d.disk.ReadAt(before[p], int64(p)); err != nil {
						t.Fatal(err)
					}
				}
				data := bytes.Clone(d.memory[p : p+block])
				isCommit := p > js && p < js+4096*block && binary.BigEndian.Uint32(data) == 0xc03b3998 && binary.BigEndian.Uint32(data[4:]) == 2
				if isCommit && binary.BigEndian.Uint32(before[p][4:]) != 2 {
					t.Fatal("expected stale commit in reused slot")
				}
				events = append(events, write{p, data, isCommit})
			}
		case 6:
			events = append(events, write{})
		default:
			t.Fatal("unexpected op", op)
		}
		return 0
	}
	if d.run(op) != 0 {
		t.Fatal("record")
	}
	if len(events) == 0 || events[len(events)-1].data != nil {
		t.Fatal("returned without final flush")
	}
	if op == 4 {
		checkSuper(t, oldSuper, before[0], true)
	}
	after := make(map[uint64][]byte)
	for p := range before {
		after[p] = bytes.Clone(d.memory[p : p+block])
	}

	// Simulate reliable replay. Only the touched blocks need to be reloaded
	// between trials. Ensure recovery persists the result, including cleanup.
	media := make(map[uint64][]byte)
	storage.HostGate = func(g, h, op, a, n, c, e uint64) uint64 {
		if op == 6 {
			return 0
		}
		if op != 5 {
			t.Fatal("unexpected replay op", op)
		}
		for p := a; p < a+n; p += block {
			if before[p] == nil {
				t.Fatal("unexpected replay destination", p)
			}
			media[p] = bytes.Clone(d.memory[p : p+block])
		}
		return 0
	}
	rng := rand.New(rand.NewSource(193))
	durable := 0
	seenCommit := false
	for cut := 0; cut <= len(events); cut++ {
		if cut > 0 && events[cut-1].data == nil {
			durable = cut
		}
		for trial := 0; trial < 20; trial++ {
			for p, data := range before {
				media[p] = data
			}
			committed := false
			for i, w := range events[:cut] {
				if w.data == nil {
					continue
				}
				if i >= durable {
					switch trial {
					case 0:
						continue // lose all pending writes
					case 1: // keep all
					case 2:
						if i != cut-1 {
							continue
						} // keep only the last
					default:
						if rng.Intn(2) == 0 {
							continue
						}
					}
				}
				media[w.pos] = w.data
				committed = committed || w.commit
			}
			for p, data := range media {
				copy(d.memory[p:], data)
			}
			if got := d.run(1); got != 0 {
				t.Fatalf("cut=%d trial=%d recovery=%d", cut, trial, got)
			}
			want := before
			if committed {
				want = after
				seenCommit = true
			}
			for p, data := range want {
				if p >= js && p < js+4096*block {
					continue
				}
				if op == 4 && !committed && p == 0 {
					data = oldSuper
				}
				if !bytes.Equal(media[p], data) {
					t.Fatalf("cut=%d trial=%d committed=%v home=%d", cut, trial, committed, p/block)
				}
			}
			if binary.BigEndian.Uint32(media[js][28:]) != 0 {
				t.Fatal("published journal after replay")
			}
		}
	}
	if !seenCommit {
		t.Fatal("missing commit")
	}
}

// Exercise both sides of each bitmap boundary and both ends of the journal.
// No invalid image or bitmap may reach the device.
func TestSparseJournal(t *testing.T) {
	d := newDriver(t, makeBase(t))
	for _, tc := range []struct {
		pos  int
		want int64
	}{
		{1024 + 1020, -117}, {js + 44, -95}, {js + 48, -117},
	} {
		d.memory[tc.pos] ^= 1
		if got := d.run(2); got != tc.want || d.calls != 0 {
			t.Fatalf("pos=%d result=%d io=%d", tc.pos, got, d.calls)
		}
		d.memory[tc.pos] ^= 1
	}
	for _, j := range []int{32801, 32801 + 4095} {
		d.marks[j/8] |= 1 << (j & 7)
		if d.run(2) != -117 || d.calls != 0 {
			t.Fatal("accepted journal mark", j)
		}
		clear(d.marks[:])
	}
	homes := []int{7, 8, 63, 64, 1023, 1024, 32800, 32801 + 4096, 65535}
	for _, j := range homes {
		d.marks[j/8] |= 1 << (j & 7)
	}
	if got := d.run(2); got != 0 {
		t.Fatal("sync", got)
	}
	for i, j := range homes {
		if got := binary.BigEndian.Uint32(d.memory[js+block+36+8*i:]); int(got) != j {
			t.Fatal("descriptor", i, got, j)
		}
	}
	fsck(t, d.path)
}
