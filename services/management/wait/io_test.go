package wait

import (
	"bytes"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"sync"
	"testing"
)

func ioRequest(proto Protocol, id uint64, method uint16, flags, addrCap uint32, lengths []uint64, payload []byte) submission {
	v := make([]byte, 16)
	le.PutUint32(v, flags)
	le.PutUint32(v[4:], uint32(len(lengths)))
	le.PutUint32(v[12:], addrCap)
	var count uint64
	for _, n := range lengths {
		v = le.AppendUint64(v, n)
		count += n
	}
	out := 0
	if method == 1 {
		out = int(count)
		if addrCap > 0 {
			out += int(addrCap) + 8
		}
	}
	s := build(proto, method, id, append(v, payload...), out)
	le.PutUint32(s.body[52:], 3)
	le.PutUint64(s.body[56:], count)
	return s
}
func TestClaimMigrationAndPartialWriteback(t *testing.T) {
	p := port(1)
	q, e := NewChannel(PipeBytes, ref(40), 4096, 4096)
	check(t, e)
	buf := bytes.Repeat([]byte{23}, 100)
	check(t, q.Offer(buf, nil))
	s := ioRequest(Pipe, 1, 1, 0, 0, []uint64{64, 0, 128, 64}, nil)
	x := s.submit(t, p)
	hold := m.HoldWait{Thread: s.g.Route.Thread, Operation: op(1), From: a, To: b, RunGen: 1}
	check(t, x.Hold(op(7), hold))
	if _, _, e := p.Take(session, op(8), 1); e != control.ErrAgain {
		t.Fatal(e)
	}
	check(t, x.IOStep(q, 10, false))
	check(t, x.IOStep(q, 11, true))
	state, data, _, _, e := q.PipeState(ref(20))
	check(t, e)
	encode(t, 13, state)
	if len(data) != 0 || s.value() != 100 || !bytes.Equal(s.output(), buf) {
		t.Fatal(s.output())
	}
	id, events, e := p.Take(session, op(9), 1)
	check(t, e)
	if len(events) != 1 || events[0].Operation != op(1) || events[0].Kind != 2 || events[0].Value != 1 {
		t.Fatal(events)
	}
	if p.Ack(session, op(9), id) != Conflict {
		t.Fatal("released unsaved batch")
	}
	if same, _, e := p.Take(session, op(9), 1); e != nil || same != id {
		t.Fatal(same, e)
	}
	saved, e := p.Save(session, id, 0)
	check(t, e)
	encode(t, 11, saved)
	snap, _, e := x.Snapshot(12)
	check(t, e)
	encode(t, 9, snap)
	if snap.Stage != 5 {
		t.Fatal(snap.Stage)
	}
	if x.Dispatch(s.g.Route, func(m.Event) error { return nil }) != Denied {
		t.Fatal("old route")
	}
	next := Session{ref(55), 2}
	if p.Replace(session, next, false) != Denied {
		t.Fatal("replaced before drain")
	}
	check(t, p.Replace(session, next, true))
	if p.Ack(session, op(9), id) != Stale {
		t.Fatal("stale ack")
	}
	id2, ev, e := p.Take(next, op(10), 1)
	check(t, e)
	if id2 == id || ev[0].Flags != 1 {
		t.Fatal(id2, ev)
	}
	_, e = p.Save(next, id2, 0)
	check(t, e)
	check(t, p.Ack(next, op(10), id2))
	check(t, p.Ack(next, op(10), id2))
	check(t, x.Route(op(7), m.RouteWait{Choice: m.Choice{Decision: control.Commit}, ThreadOp: ref(98).ID, RunGen: 2}))
	route := Route{s.g.Route.Thread, b, 2, 2}
	var copied []byte
	e = x.Dispatch(route, func(m.Event) error {
		if x.Hold(op(13), m.HoldWait{Thread: route.Thread, Operation: op(1), From: b, To: a, RunGen: 2}) != control.ErrAgain {
			t.Fatal("moved during copy")
		}
		return x.CopyRead(func(i int, off uint64, v []byte) (int, error) {
			if i == 2 {
				copied = append(copied, v[:16]...)
				return 16, Stale
			}
			copied = append(copied, v...)
			return len(v), nil
		})
	})
	if e != Stale || len(copied) != 80 {
		t.Fatal(e, len(copied))
	}
	stateIO, e := x.IOState()
	check(t, e)
	encode(t, 10, stateIO.Progress)
	if stateIO.Progress.Delivered != 80 || stateIO.Progress.Effect != 100 {
		t.Fatal(stateIO)
	}
	for range 2 {
		check(t, x.Dispatch(route, func(m.Event) error {
			return x.CopyRead(func(i int, off uint64, v []byte) (int, error) {
				if i != 2 || off != 16 || len(v) != 20 {
					t.Fatal(i, off, len(v))
				}
				copied = append(copied, v...)
				return len(v), nil
			})
		}))
	}
	if !bytes.Equal(copied, buf) {
		t.Fatal(copied)
	}
}
func TestIOBoundaries(t *testing.T) {
	p := port(24)
	q, e := NewChannel(PipeBytes, ref(40), 8, 4)
	check(t, e)
	check(t, q.Offer([]byte("123456"), nil))
	s := ioRequest(Pipe, 1, 2, 0, 0, []uint64{4}, []byte("ABCD"))
	x := s.submit(t, p)
	if x.IOStep(q, 11, false) != control.ErrAgain {
		t.Fatal("partial atomic write")
	}
	_, v, _, _, e := q.PipeState(ref(2))
	check(t, e)
	if string(v) != "123456" {
		t.Fatal(string(v))
	}
	_, e = q.Pop(2)
	check(t, e)
	check(t, x.IOStep(q, 12, false))
	_, e = q.Pop(3)
	check(t, e)
	s = ioRequest(Pipe, 2, 2, 0, 0, []uint64{5}, []byte("vwxyz"))
	x = s.submit(t, p)
	check(t, x.IOStep(q, 12, false))
	check(t, x.IOStep(q, 13, false))
	msg, e := q.Pop(20)
	check(t, e)
	if string(msg.Bytes) != "6ABCDvwx" || s.value() != 3 {
		t.Fatal(string(msg.Bytes), s.value())
	}
	check(t, q.CloseEnd(false))
	s = ioRequest(Pipe, 3, 2, 0, 0, []uint64{1}, []byte{1})
	check(t, s.submit(t, p).IOStep(q, 12, false))
	if s.errno() != 32 {
		t.Fatal("EPIPE")
	}
	q, e = NewChannel(Stream, ref(41), 512, 0)
	check(t, e)
	check(t, q.Offer([]byte("part"), nil))
	s = ioRequest(Socket, 4, 1, WaitAll, 0, []uint64{8}, nil)
	s.relative(8)
	x = s.submit(t, p)
	if x.IOStep(q, 12, false) != control.ErrAgain {
		t.Fatal("WAITALL")
	}
	pending, e := x.IOState()
	check(t, e)
	if string(pending.Stable) != "part" || pending.Progress.Effect != 4 {
		t.Fatal(pending)
	}
	check(t, q.Offer([]byte("ial"), nil))
	check(t, x.IOStep(q, 18, false))
	if string(s.output()) != "partial" || s.value() != 7 {
		t.Fatal(s.output())
	}
	check(t, q.CloseEnd(true))
	s = ioRequest(Socket, 5, 1, 0, 0, []uint64{8}, nil)
	check(t, s.submit(t, p).IOStep(q, 12, false))
	if s.value() != 0 || s.g.Area.Bytes[76] != 1 {
		t.Fatal("EOF")
	}
	q, e = NewChannel(Datagram, ref(42), 64, 0)
	check(t, e)
	check(t, q.Offer([]byte("hello"), []byte("source")))
	for index, flag := range []uint32{Peek | Trunc, Trunc} {
		s = ioRequest(Socket, 6+uint64(index), 1, flag, 2, []uint64{2}, nil)
		x = s.submit(t, p)
		check(t, x.IOStep(q, 13, false))
		check(t, x.IOStep(q, 14, false))
		if s.value() != 5 || s.g.Area.Bytes[76] != 6 || s.g.Area.Bytes[80] != 2 || string(s.output()[8:]) != "sohe" {
			t.Fatal(s.output())
		}
		st, e := x.IOState()
		check(t, e)
		if st.Original != 5 || st.Progress.Flags&4 != uint32(index)*4 {
			t.Fatal(st)
		}
	}
	check(t, q.Offer(nil, nil))
	s = ioRequest(Socket, 8, 1, 0, 0, []uint64{0}, nil)
	check(t, s.submit(t, p).IOStep(q, 13, false))
	if s.value() != 0 || s.g.Area.Bytes[76] != 0 {
		t.Fatal("zero datagram became EOF")
	}
	s = ioRequest(Socket, 9, 2, 0, 0, []uint64{1}, []byte{5})
	x = s.submit(t, p)
	var wg sync.WaitGroup
	for range 32 {
		wg.Go(func() {
			if e := x.IOStep(q, 20, false); e != nil {
				t.Error(e)
			}
		})
	}
	wg.Wait()
	if msg, e = q.Pop(8); e != nil || !bytes.Equal(msg.Bytes, []byte{5}) {
		t.Fatal(msg, e)
	}
	if _, e = q.Pop(8); e != control.ErrAgain {
		t.Fatal("duplicate send")
	}
}
func TestDedicatedDrain(t *testing.T) {
	p := port(1)
	q, _ := NewChannel(Stream, ref(20), 64, 0)
	s := ioRequest(Socket, 1, 1, 0, 0, []uint64{3}, nil)
	v := s.g.Area.Bytes
	le.PutUint32(v, Dedicated)
	le.PutUint64(v[32:], 92)
	le.PutUint64(v[48:], 3)
	s.g.Data = Region{s.g.Area.Object, 4, 1, make([]byte, 3)}
	if _, _, e := p.Submit(s.proto, s.method, s.body, s.g, 10); e != Denied {
		t.Fatal("alias", e)
	}
	s.g.Data.Object = ref(90)
	s.g.Drain = func() error { return control.ErrAgain }
	x := s.submit(t, p)
	check(t, q.Offer([]byte("new"), nil))
	check(t, x.IOStep(q, 10, false))
	ev, done := x.Query()
	if !done || ev.Outcome != -21 || ev.Flags != 2 || ev.Value != 0 {
		t.Fatal(ev)
	}
}

func TestBatchPrefixAndRegionOwnership(t *testing.T) {
	p := port(2)
	q, _ := NewChannel(PipeBytes, ref(99), 64, 4)
	check(t, q.Offer([]byte("xyz"), nil))
	var tickets []*Ticket
	for i := uint64(1); i <= 2; i++ {
		s := ioRequest(Pipe, i, 1, 0, 0, []uint64{1}, nil)
		x := s.submit(t, p)
		tickets = append(tickets, x)
		check(t, x.IOStep(q, 10, false))
	}
	n, events, e := p.Take(session, op(44), 2)
	check(t, e)
	if len(events) != 2 {
		t.Fatal(len(events))
	}
	_, e = p.Save(session, n, 0)
	check(t, e)
	if e = p.Ack(session, op(44), n); e != Conflict {
		t.Fatal(e)
	}
	_, e = p.Save(session, n, 1)
	check(t, e)
	check(t, p.Ack(session, op(44), n))
	next := ioRequest(Pipe, 3, 1, 0, 0, []uint64{1}, nil)
	next.g.Area.Object = tickets[0].grant.Area.Object
	if _, _, e = p.Submit(Pipe, 1, next.body, next.g, 11); e != Conflict {
		t.Fatal(e)
	}
	check(t, tickets[0].Dispatch(tickets[0].grant.Route, func(m.Event) error {
		return tickets[0].CopyRead(func(_ int, _ uint64, b []byte) (int, error) { return len(b), nil })
	}))
	next.submit(t, p)
}
func TestWakeDuringTakeTimeout(t *testing.T) {
	for range 128 {
		p := port(1)
		s := word(1, 1, 4096, 1)
		ticket := s.submit(t, p)
		q := m.NewWordQueues(3)
		a := mapping(func(uint64, uint64) (uint32, error) { return 1, nil })
		if ticket.WordStep(q, ref(42), 1, a, 10, m.Pending) != control.ErrAgain {
			t.Fatal("expected pending")
		}
		key, e := a.Key(4096, false)
		check(t, e)
		var wg sync.WaitGroup
		var first uint64
		wg.Go(func() {
			n, _, e := p.Take(session, op(90), 1)
			if e != nil && e != control.ErrAgain {
				t.Error(e)
			}
			first = n
		})
		wg.Go(func() {
			if n, e := q.Wake(op(88), key, 1, 1); e != nil || n != 1 {
				t.Error(n, e)
			}
			if e := ticket.WordStep(q, ref(42), 1, a, 11, m.Pending); e != nil {
				t.Error(e)
			}
		})
		wg.Wait()
		n, events, e := p.Take(session, op(90), 1)
		check(t, e)
		if first != 0 && first != n || len(events) != 1 || events[0].Outcome != 0 {
			t.Fatal(first, n, events)
		}
	}
}
