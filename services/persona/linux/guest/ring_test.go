//go:build glendaguest

package guest

import (
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

var ringGate func(h, op, a, b, c, d uint64) uint64

func TestRing(t *testing.T) {
	var loan [4096]byte
	var user [16384]byte
	var pin runtime.Pinner
	pin.Pin(&loan[0])
	defer pin.Unpin()
	var p page
	p[2], p[3], p[21] = uint64(uintptr(unsafe.Pointer(&loan[0]))), 4096, 2
	w := &tasks[2]
	w.leader = 1
	key := uint64(117)
	var writes, closes int
	var readonly bool
	var levels []uint64
	ringGate = func(h, op, a, b, c, d uint64) uint64 {
		switch h {
		case 0:
			switch op {
			case 1:
				if c == 3 && d == 2 {
					return 0
				}
			case 4, 5:
				if a > uint64(len(user)) || c > uint64(len(user))-a {
					return ^uint64(13)
				}
				if op == 4 {
					if readonly {
						return ^uint64(13)
					}
					copy(user[a:a+c], loan[b:b+c])
				} else {
					copy(loan[b:b+c], user[a:a+c])
				}
				return 0
			}
		case 9:
			switch op {
			case 34:
				if b>>62 == 1 && a == key {
					levels = append(levels, b&^(1<<62))
					return 0
				}
				if b == 1<<63 && c == 0 {
					p[8], p[9] = key, 0
					return 5
				}
			case 2:
				closes++
				return 0
			case 17:
				if a == 5 {
					p[8], p[9] = key, 0
					return ringKind
				}
				return ^uint64(8)
			case 11:
				if a == 4 {
					return 2
				}
				return ^uint64(8)
			case 7:
				p[9] = 0100600
				return 0
			case 19:
				if a == 4 && c == 23 && string(loan[:b]) == "abc" {
					writes++
					return b
				}
			case 3:
				if a == 4 && b == 3 {
					copy(loan[:], "xyz")
					return b
				}
			}
		case 12:
			if op == 5 && b == 5 && d == 3 {
				return levels[len(levels)-1] & c
			}
			switch op {
			case 1:
				p[8] = 0
				return 123
			case 2, 3:
				return 0
			case 4:
				p[8], p[9], p[10] = 0, 0, 1
				return 0
			}
		}
		t.Fatalf("unexpected gate %d %d %d %d %d %d", h, op, a, b, c, d)
		return 0
	}
	defer func() { p.cancelWait(); ringGate = nil; *w = task{}; p.cutRings(1, 0, userLimit) }()
	check := func(got, want int64) {
		t.Helper()
		if got != want {
			t.Fatalf("got %d, want %d", got, want)
		}
	}
	le := binary.LittleEndian
	params, ring, sqe := user[128:], user[4096:], user[8192:]
	check(p.ringSetup(w, 1, 0), -14)
	check(p.ringSetup(w, 0, 128), -22)
	check(p.ringSetup(w, 65, 128), -22)
	params[8] = 1
	check(p.ringSetup(w, 1, 128), -22)
	params[8] = 0
	readonly = true
	check(p.ringSetup(w, 1, 128), -14)
	check(int64(closes), 1)
	readonly = false
	check(p.ringSetup(w, 1, 128), 5)
	if le.Uint32(params) != 1 || le.Uint32(params[4:]) != 2 || le.Uint32(params[20:]) != 1 || le.Uint32(params[64:]) != 96 || le.Uint32(params[100:]) != 64 {
		t.Fatal("invalid queue layout")
	}
	p.files(17, 5, 0, 0, 0)
	check(p.ringMap(4096, 100, 3, 2, 0), -22)
	check(p.ringMap(4096, 100, 3, 0x8001, 0), 4096)
	check(p.ringMap(4096, 100, 3, 1, 0), -16)
	check(p.ringMap(8192, 64, 3, 1, ringSQEs), 8192)
	enter := func(min uint64) int64 { return p.ringEnter(w, 5, 1, min, 1, 0, 8) }
	w.leader = 3
	check(enter(0), -1)
	w.leader = 1
	w.filter = 1
	check(enter(0), -1)
	w.filter = 0
	check(p.ringEnter(w, 6, 1, 0, 0, 0, 0), -9)
	check(p.ringEnter(w, 5, 1, 0, 2, 0, 0), -22)
	check(p.ringEnter(w, 5, 1, 0, 0, 8, 8), -95)
	check(enter(3), -22)
	// Poll sees direct SQ tail stores before any enter.
	le.PutUint64(user[1024:], 5|5<<32)
	check(p.scanPoll(1024, 1, 0, 3), 1)
	check(int64(user[1030]), 4)
	ring[4] = 1
	check(p.scanPoll(1024, 1, 0, 3), 0)
	check(int64(user[1030]), 0)
	ring[4] = 2
	check(enter(0), -22)
	ring[4] = 1
	ring[96] = 1
	check(enter(0), -22)
	ring[96] = 0
	sqe[32] = 42
	check(enter(1), 1)
	if ring[0] != 1 || ring[36] != 1 || ring[64] != 42 {
		t.Fatal("NOP publication")
	}
	ring[4] = 2
	sqe[0] = 3
	check(enter(1), 1)
	check(int64(int32(le.Uint32(ring[88:]))), -95)
	ring[4] = 3
	sqe[0] = 23
	sqe[4] = 4
	sqe[8] = 23
	le.PutUint64(sqe[16:], 12288)
	sqe[24] = 3
	copy(user[12288:], "abc")
	check(enter(0), -16)
	check(int64(writes), 0)
	ring[32] = 3
	check(enter(0), -22)
	ring[32] = 2
	readonly = true
	check(enter(0), -14)
	readonly = false
	check(enter(2), -11)
	if !w.blocked || w.ringDone != 1 || writes != 1 {
		t.Fatal("missing parked prefix")
	}
	w.waitnr = 426
	w.blocked = false
	if m, _ := p.filterWaits(2, 0, 0); m != 0 {
		t.Fatal("spinning")
	}
	ring[4] = 4
	p[21] = 1
	sqe[0] = 22
	le.PutUint64(sqe[8:], ^uint64(0))
	check(p.ringEnter(&tasks[1], 5, 1, 0, 0, 0, 0), 1)
	if string(user[12288:12291]) != "xyz" || ring[72] != 3 || ring[88] != 3 {
		t.Fatal("regular file transfer")
	}
	if m, _ := p.filterWaits(2, 0, 0); m != 2 {
		t.Fatal("lost wakeup")
	}
	p[21] = 2
	p.cancelWait()
	ring[4] = 5
	check(enter(2), 1)
	check(int64(ring[0]), 4)
	ring[32] = 4
	sqe[4] = 7
	check(enter(1), 1)
	check(int64(int32(le.Uint32(ring[72:]))), -9)
	// Consuming the last two CQEs and filling SQ lowered both bits;
	// the failed file operation produced a new completion and freed SQ.
	check(int64(levels[len(levels)-2]), 0)
	check(int64(levels[len(levels)-1]), 5)
	ring[32] = 5
	check(p.scanPoll(1024, 1, 0, 3), 1)
	check(int64(user[1030]), 4)
	key++
	check(enter(0), -1)
	key--
	p.cutRings(1, 4096, 8192)
	check(enter(0), -14)
	p.cutRings(1, 0, userLimit)
	check(enter(0), -1)
}
