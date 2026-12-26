package nginx

import "testing"

func TestDescriptorLimits(t *testing.T) {
	for _, node := range []uint64{1, 2} {
		s, err := New(Config{Local: node, Machine: 62, Master: 2, Worker: 3, Admit: func() bool { return true }})
		if err != nil {
			t.Fatal(err)
		}
		check := func(pid, tid uint64, target, resource uint32, newLimit, old, want uint64) {
			t.Helper()
			p := make([]byte, 32)
			le.PutUint64(p, 3)
			le.PutUint32(p[8:], target)
			le.PutUint32(p[12:], resource)
			le.PutUint64(p[16:], newLimit)
			le.PutUint64(p[24:], old)
			m := new(clockOutput)
			v, e := s.Handle(t.Context(), Request{Ticket: 1, PID: pid, TID: tid, Handle: 3, Method: 17, Payload: p}, m)
			if e != nil || v.Business != want || v.Value != 0 {
				t.Fatal(node, pid, tid, v, e)
			}
			if want == 0 && old != 0 {
				if m.writes != 1 || le.Uint64(m.data[:]) != 192 || le.Uint64(m.data[8:]) != 192 {
					t.Fatal("soft/hard", m)
				}
			} else if m.writes != 0 {
				t.Fatal("unauthorized write")
			}
		}
		for _, who := range [][2]uint64{{2, 2}, {3, 3}, {3, 4}, {3, 5}} {
			pid, tid := who[0], who[1]
			check(pid, tid, 0, 7, 0, 0x9008, 0)
			check(pid, tid, uint32(pid), 7, 0, 0x9008, 0)
			check(pid, tid, 0, 7, 0, 0, 0)
			check(pid, tid, 1, 7, 0, 0x9008, 3)
			check(pid, tid, 0, 7, 1, 0x9008, 1)
			check(pid, tid, 0, 7, 0, 0x9009, 14)
			check(pid, tid, 0, 8, 0, 0x9008, unsupported)
		}
		for _, who := range [][2]uint64{{1, 1}, {2, 3}, {3, 2}, {3, 65}, {4, 4}} {
			check(who[0], who[1], 0, 7, 0, 0x9008, denied)
		}
	}
}
