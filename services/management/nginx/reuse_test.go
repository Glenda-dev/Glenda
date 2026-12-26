package nginx

import (
	"context"
	"testing"
)

func TestEpollKeepsDescriptionOnNumberReuse(t *testing.T) {
	ctx := context.Background()
	a := authority{fds: make(map[uint32]*descriptor)}
	ep := a.events(operation{method: 4}, nil).value
	d := a.fds[uint32(ep)]
	old := a.events(operation{method: 10}, nil).value
	original := a.fds[uint32(old)]
	alias := a.files(ctx, operation{method: 6, arg: [7]uint64{old}}, original)
	if alias.code != 0 || alias.value == old {
		t.Fatal(alias)
	}
	ctl := func(op, cookie uint64) uint64 {
		return a.events(operation{method: 5, arg: [7]uint64{ep, op, old, 1 | 1<<31, cookie}}, d).code
	}
	if ctl(1, 19) != 0 || a.close(ctx, uint32(old), original).code != 0 {
		t.Fatal("close")
	}
	if ctl(2, 0) != badfd || a.events(operation{method: 10}, nil).value != old {
		t.Fatal("number reuse")
	}
	if ctl(2, 0) != 2 || ctl(3, 0) != 2 || ctl(1, 27) != 0 || ctl(1, 33) != 17 {
		t.Fatal("control selected old object")
	}
	fresh := a.fds[uint32(old)]
	check := func(cookie uint64) {
		t.Helper()
		r := a.scan(ctx, operation{arg: [7]uint64{ep}, limit: 4096})
		if r.code != 0 || cookie == 0 && len(r.out) != 0 || cookie != 0 && (len(r.out) != 16 || le.Uint64(r.out[8:]) != cookie) {
			t.Fatalf("wanted %d, got %+v", cookie, r)
		}
	}
	check(0)
	original.eventWrite(le.AppendUint64(nil, 1))
	check(19)
	fresh.eventWrite(le.AppendUint64(nil, 1))
	check(27)
	if a.close(ctx, uint32(old), fresh).code != 0 || len(d.watches) != 1 {
		t.Fatal("removed live alias")
	}
	original.eventWrite(le.AppendUint64(nil, 1))
	check(19)
	if a.close(ctx, uint32(alias.value), original).code != 0 || len(d.watches) != 0 {
		t.Fatal("last close")
	}
	check(0)
}

func TestEventCounterPulseDirection(t *testing.T) {
	a := authority{fds: make(map[uint32]*descriptor)}
	ep := a.events(operation{method: 4}, nil).value
	d := a.fds[uint32(ep)]
	fd := a.events(operation{method: 10, arg: [7]uint64{2, 1}}, nil).value
	alias := a.fds[uint32(fd)]
	if v := a.events(operation{method: 5, arg: [7]uint64{ep, 1, fd, 1 | 1<<31, 89}}, d); v.code != 0 {
		t.Fatal(v)
	}
	scan := func(want int) {
		t.Helper()
		r := a.scan(t.Context(), operation{arg: [7]uint64{ep}, limit: 4096})
		if r.code != 0 || len(r.out) != want {
			t.Fatalf("wanted %d bytes, got %+v", want, r)
		}
	}
	scan(16)
	alias.eventRead(8)
	scan(0)
	alias.eventWrite(le.AppendUint64(nil, 1))
	scan(16)
}
