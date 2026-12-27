package nginx

import (
	"bytes"
	"testing"
	"testing/fstest"
)

func TestTakeDeadline(t *testing.T) {
	for _, mode := range []string{"deadline", "wake", "unlimited", "absent", "invalid", "negative", "backwards"} {
		t.Run(mode, func(t *testing.T) {
			var ticks int
			var writes int
			var eventfd *descriptor
			until := uint64(20)
			clock := func() (uint64, bool) {
				ticks++
				if mode == "invalid" {
					return 0, false
				}
				if mode == "negative" {
					return ^uint64(0), true
				}
				if ticks == 1 {
					return 10, true
				}
				if mode == "backwards" {
					return 9, true
				}
				if mode == "wake" {
					eventfd.counter = 1
				}
				return 20, true
			}
			if mode == "absent" || mode == "unlimited" {
				clock = nil
			}
			s, err := New(Config{Local: 2, Master: 2, Worker: 3, Machine: 62, Monotonic: clock, Admit: func() bool { return true },
				Peer: func(uint64) uint64 { return 33 }, LoadWord: func(uint64) (uint32, error) { return 0, nil },
				WaitResult: func(uint64, uint64, []byte) error { writes++; return nil }})
			if err != nil {
				t.Fatal(err)
			}
			if err = s.Provide(fstest.MapFS{}, new(fakeStream)); err != nil {
				t.Fatal(err)
			}
			a := &s.authority
			fd := a.install(&descriptor{kind: event}).value
			eventfd = a.fds[uint32(fd)]
			open := operation{identity: identity{3, 3, factoryHandle}, method: 1, sender: 2, arg: [7]uint64{workerEpoch, 2, 1}}
			submit := operation{identity: identity{3, 3, readyHandle}, method: 1, sender: 2, arg: [7]uint64{workerEpoch, 3, 0, 0, 1}, in: le.AppendUint64(nil, fd|1<<32)}
			if a.execute(t.Context(), open).code != 0 || a.execute(t.Context(), submit).code != 0 {
				t.Fatal("submit")
			}
			take := func(seq, deadline, code uint64) []byte {
				t.Helper()
				var payload []byte
				for _, v := range []uint64{portBase + 3, workerEpoch, seq, 0, deadline, 48} {
					payload = le.AppendUint64(payload, v)
				}
				r, e := s.Handle(t.Context(), Request{Ticket: seq, PID: 3, TID: 3, Handle: portBase + 3, Method: 1, Payload: payload}, waitPages(nil))
				if e != nil || r.Business != code || code != 0 && len(r.Payload) != 0 {
					t.Fatalf("take %d until %d expected %d got %+v %v", seq, deadline, code, r, e)
				}
				return r.Payload
			}
			switch mode {
			case "absent":
				take(4, until, 4)
				return
			case "invalid", "negative", "backwards":
				take(4, until, 5)
				return
			case "unlimited":
				eventfd.counter = 1
				until = ^uint64(0)
			case "deadline":
				take(4, until, 8)
				if ticks != 2 || writes != 0 {
					t.Fatal("touched business on timeout")
				}
				eventfd.counter = 1
				take(4, until, 8)
				take(4, until+1, 10)
			}
			first := take(5, until, 0)
			if len(first) != 64 || le.Uint64(first) == 0 || le.Uint64(first[24:]) != 3 || !bytes.Equal(first, take(5, until, 0)) || writes != 2 {
				t.Fatal("batch mismatch")
			}
			if mode == "unlimited" {
				take(5, until-1, 4)
			} else {
				take(5, until-1, 10)
			}
			take(5, 0, 10)
			if mode == "deadline" {
				take(4, until, 8)
			}
		})
	}
}
