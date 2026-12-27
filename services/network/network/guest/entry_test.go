//go:build glendaguest

package guest

import (
	"bytes"
	"encoding/binary"
	"runtime"
	"testing"
	"unsafe"
)

// The resident gateway serializes Entry. Model each call to the driver,
// clock and IP stack in order, with all three sharing the caller's loan.
type networkStep struct {
	name   string
	args   [4]uint64
	result uint64
}

var networkHost struct {
	t             *testing.T
	p             page
	loan, initial [4096]byte
	steps         []networkStep
}

func networkCall(name string, a, b, c, d uint64) uint64 {
	s := &networkHost
	if len(s.steps) == 0 {
		s.t.Fatalf("unexpected %s", name)
	}
	next := s.steps[0]
	s.steps = s.steps[1:]
	if name != next.name || next.args != [4]uint64{a, b, c, d} {
		s.t.Fatalf("got %s %v, want %s %v", name, [4]uint64{a, b, c, d}, next.name, next.args)
	}
	return next.result
}

//go:linkname networkGate glenda_gate
func networkGate(g, h, op, a, b, c, d uint64) uint64 {
	s := &networkHost
	if g != s.p[0] {
		s.t.Fatal("wrong gateway")
	}
	name := map[[2]uint64]string{
		{driver, 1}: "mac", {driver, 2}: "rx", {driver, 3}: "tx", {driver, 5}: "link",
		{0, 7}: "clock", {0, 10}: "random",
	}[[2]uint64{h, op}]
	r := networkCall(name, a, b, c, d)
	switch name {
	case "rx":
		if r == frame {
			clear(s.loan[:frame])
		}
	case "tx":
		if !bytes.Equal(s.loan[:a], bytes.Repeat([]byte{0xaa}, int(a))) {
			s.t.Fatal("wrong outgoing frame")
		}
	case "random":
		binary.LittleEndian.PutUint64(s.loan[:8], 17)
	}
	return r
}

//go:linkname networkIP glenda_ip
func networkIP(op, a, b, c, d, loan, capacity uint64) uint64 {
	s := &networkHost
	if loan != s.p[2] || capacity != s.p[3] {
		s.t.Fatal("wrong loan")
	}
	name := map[uint64]string{
		100: "init", 101: "ingest", 102: "advance", 103: "output", 104: "ack",
		1: "socket", 3: "bind", 16: "setoption", 17: "getoption",
		2: "close", 5: "send", 6: "recv", 7: "poll", 13: "pump", 14: "status",
	}[op]
	r := networkCall(name, a, b, c, d)
	switch name {
	case "ingest":
		if !bytes.Equal(s.loan[:a], make([]byte, a)) {
			s.t.Fatal("wrong incoming frame")
		}
	case "output":
		if r == frame {
			for i := range s.loan[:frame] {
				s.loan[i] = 0xaa
			}
		}
	case "send":
		if !bytes.Equal(s.loan[:b], s.initial[:b]) {
			s.t.Fatal("send consumed device data")
		}
	case "recv":
		// The stack stores the peer before checking for EAGAIN.
		binary.LittleEndian.PutUint64(s.loan[b:b+8], 0x7f00000118eb)
		if r == 3 {
			copy(s.loan[:], "abc")
		}
	case "status":
		if a == 14 {
			for i := uint64(0); i < 18; i++ {
				binary.LittleEndian.PutUint64(s.loan[i*8:], i+1)
			}
		}
	}
	return r
}

func TestNetworkLoan(t *testing.T) {
	s := &networkHost
	var pin runtime.Pinner
	pin.Pin(&s.p)
	pin.Pin(&s.loan[0])
	defer pin.Unpin()
	defer func() { started = false; clear(saved[:]); s.t = nil; s.steps = nil }()
	for i := range s.initial {
		s.initial[i] = byte(i*7 + 1)
	}

	// Both passes overwrite the entire frame, including bytes outside a
	// short socket result. A blocked transmission must never be acked.
	pre := []networkStep{
		{"rx", [4]uint64{frame}, frame}, {"ingest", [4]uint64{frame}, 0}, {"rx", [4]uint64{frame}, again},
		{"clock", [4]uint64{}, 10}, {"advance", [4]uint64{10}, 0}, {"output", [4]uint64{}, frame},
		{"tx", [4]uint64{frame}, again},
	}
	post := []networkStep{
		{"clock", [4]uint64{}, 11}, {"advance", [4]uint64{11}, 0}, {"output", [4]uint64{}, frame},
		{"tx", [4]uint64{frame}, frame}, {"ack", [4]uint64{}, 0}, {"output", [4]uint64{}, 0},
	}
	cold := []networkStep{
		{"mac", [4]uint64{}, 2}, {"random", [4]uint64{0, 8}, 8}, {"init", [4]uint64{2, 17, 4096, 8 << 20}, 0},
	}
	rxError := []networkStep{pre[0], {"ingest", [4]uint64{frame}, invalid}}
	txError := append(post[:3:3], networkStep{"tx", [4]uint64{frame}, invalid})
	for _, tc := range []struct {
		name          string
		op            uint64
		request       networkStep
		before, after []networkStep
		cold          bool
	}{
		{"send over frame boundary", 5, networkStep{"send", [4]uint64{9, frame + 1}, 31}, pre, post, true},
		{"accepted send despite tx error", 5, networkStep{"send", [4]uint64{9, 16}, 16}, pre, txError, false},
		{"short recv", 6, networkStep{"recv", [4]uint64{9, 32}, 3}, pre, post, false},
		{"peer straddles frame", 6, networkStep{"recv", [4]uint64{9, frame - 3}, again}, pre, post, false},
		{"poll", 7, networkStep{"poll", [4]uint64{9, 5}, 4}, pre, post, false},
		{"pump", 13, networkStep{"pump", [4]uint64{}, 0}, pre, nil, false},
		{"link", 14, networkStep{"link", [4]uint64{}, 1}, pre, nil, false},
		{"snapshot", 14, networkStep{"status", [4]uint64{14}, 144}, pre, nil, false},
		{"pre dispatch failure", 7, networkStep{"", [4]uint64{9, 5}, invalid}, rxError, nil, false},
		{"close despite rx error", 2, networkStep{"close", [4]uint64{9}, 0}, rxError, post, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s.t = t
			started = !tc.cold
			s.loan = s.initial
			s.p = page{1, 0, uint64(uintptr(unsafe.Pointer(&s.loan[0]))), uint64(len(s.loan)), 26: 4096, 27: 8 << 20}
			copy(s.p[4:8], tc.request.args[:])
			s.steps = nil
			if tc.cold {
				s.steps = append(s.steps, cold...)
			}
			s.steps = append(s.steps, tc.before...)
			if tc.request.name != "" {
				s.steps = append(s.steps, tc.request)
			}
			s.steps = append(s.steps, tc.after...)
			want := s.initial
			switch tc.request.name {
			case "recv":
				copy(want[tc.request.args[1]:], []byte{0xeb, 0x18, 1, 0, 0, 127, 0, 0})
				if tc.request.result == 3 {
					copy(want[:], "abc")
				}
			case "status":
				clear(want[:144])
				for i := 0; i < 18; i++ {
					want[i*8] = byte(i + 1)
				}
			}
			got := Entry(tc.op, uint64(uintptr(unsafe.Pointer(&s.p))))
			if got != tc.request.result || len(s.steps) != 0 {
				t.Fatalf("result %d, want %d, unconsumed steps %v", int64(got), int64(tc.request.result), s.steps)
			}
			for i, v := range want {
				if s.loan[i] != v {
					t.Fatalf("loan[%d] = %x, want %x", i, s.loan[i], v)
				}
			}
		})
	}
}
