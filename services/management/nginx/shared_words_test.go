package nginx

import (
	"context"
	"glenda/services/network/portal"
	"testing"
)

func sharedTestPlan() []byte {
	b := make([]byte, 32+4*64)
	le.PutUint64(b, 0x1314d5747)
	le.PutUint64(b[8:], 11)
	le.PutUint64(b[16:], 12)
	le.PutUint64(b[24:], 4)
	for _, pid := range []uint64{3, 2} {
		for i := range uint64(2) {
			for _, v := range []uint64{pid, 0x6000000 + 8192*i, 4096, 3, 4096 * (i + 1), 1} {
				b = le.AppendUint64(b, v)
			}
		}
	}
	return b
}

func TestSharedLayout(t *testing.T) {
	for _, off := range []int{0, 8, 16, 24, 288, 296, 304, 312, 320, 328, 336 + 32, 384 + 8, 432 + 32} {
		plan := sharedTestPlan()
		plan[off] ^= 1
		if _, e := sharedLayout(plan, 11, nil); e == nil {
			t.Fatalf("accepted changed field %d", off)
		}
	}
	plan := sharedTestPlan()
	if _, e := sharedLayout(plan[:len(plan)-1], 11, nil); e == nil {
		t.Fatal("partial alias")
	}
}

type sharedTestMemory struct{ waitPages }

func (p sharedTestMemory) Key(va uint64) (uint64, error) {
	switch va {
	case 0x6000008:
		return 4104, nil
	case 0x600200c:
		return 8204, nil
	}
	return 0, portal.ErrDenied
}

func TestSharedWordBridge(t *testing.T) { testBridge(t, false, true) }

// Use the existing authenticated bridge, real Port grants, and the routes
// established by the TID 4 move. No test driver executes a pair operation.
func testSharedWords(t *testing.T, ctx context.Context, a, b *Service, pages waitPages) {
	mem := sharedTestMemory{pages}
	call := func(s *Service, id uint64, method uint32, n int, args ...uint64) Reply {
		t.Helper()
		var raw []byte
		for _, x := range args {
			raw = le.AppendUint64(raw, x)
		}
		r, e := s.Handle(ctx, Request{Ticket: 1, PID: 3, TID: id, Handle: args[0], Method: method, Payload: raw[:n]}, mem)
		if e != nil || r.Business != 0 {
			t.Fatalf("tid=%d h=%d method=%d business=%d err=%v", id, args[0], method, r.Business, e)
		}
		return r
	}
	area := func(id uint64) []byte { return pages[4096*(id-1) : 4096*id] }
	const x, y = 0x6000008, 0x600200c
	submit := func(s *Service, id, seq uint64, method uint32, addr, arg uint64) {
		t.Helper()
		r := area(id)
		clear(r)
		size := uint64(96)
		if method == 3 {
			size = 112
			le.PutUint32(r, 2)
			le.PutUint32(r[24:], 16)
			le.PutUint64(r[96:], y)
			le.PutUint64(r[104:], 42<<32|1)
		}
		call(s, id, method, 64, wordHandle, workerEpoch, seq, portBase+id, 7, areaOffset(id), size|addr<<32, arg<<32)
	}
	query := func(s *Service, id, seq uint64) uint64 {
		return call(s, id, 7, 24, portBase+id, workerEpoch, seq).Value
	}
	take := func(s *Service, id, seq, value uint64) {
		t.Helper()
		if query(s, id, seq) != 3 || le.Uint64(area(id)[64:]) != value {
			t.Fatalf("unexpected receipt serial=%d data=%x", seq, area(id)[64:96])
		}
		reply := call(s, id, 1, 48, portBase+id, workerEpoch, seq+100, 0, 0, 48)
		if len(reply.Payload) != 64 || le.Uint64(reply.Payload[24:]) != seq || le.Uint64(reply.Payload[40:]) != 2 || le.Uint64(reply.Payload[48:]) != 1 {
			t.Fatal("wrong event", reply)
		}
		call(s, id, 3, 16, portBase+id, le.Uint64(reply.Payload))
	}
	submit(a, 3, 301, 1, x, 42)
	if query(a, 3, 301) != 2 {
		t.Fatal("early X receipt")
	}
	submit(b, 4, 302, 3, x, 0)
	take(b, 4, 302, 1)
	submit(b, 4, 303, 2, x, 1)
	take(b, 4, 303, 0)
	if query(a, 3, 301) != 2 {
		t.Fatal("old key woke moved waiter")
	}
	submit(b, 4, 304, 2, y, 1)
	take(b, 4, 304, 1)
	submit(b, 4, 305, 2, y, 1)
	take(b, 4, 305, 0)
	take(a, 3, 301, 0)
}
