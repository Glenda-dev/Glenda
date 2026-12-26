package nginx

import (
	"context"
	"glenda/services/network/portal"
	"testing"
	"time"
)

type clockOutput struct {
	Memory
	data   [16]byte
	writes int
}

func (m *clockOutput) WriteAt(va uint64, b []byte) error {
	if va != 0x9008 || len(b) != 16 {
		return portal.ErrDenied
	}
	m.writes++
	copy(m.data[:], b)
	return nil
}
func clockMessage(id, form uint32) Request {
	p := make([]byte, 32)
	le.PutUint64(p, Clock)
	le.PutUint32(p[8:], id)
	le.PutUint64(p[12:], 0x9008)
	le.PutUint32(p[28:], form)
	return Request{Ticket: 17, PID: 3, TID: 3, Handle: Clock, Method: 1, Payload: p}
}
func clockRead(t *testing.T, ctx context.Context, s *Service, id, form uint32) uint64 {
	t.Helper()
	m := new(clockOutput)
	r, e := s.Handle(ctx, clockMessage(id, form), m)
	if e != nil || r.Business != 0 || r.Value != 0 || m.writes != 1 {
		t.Fatalf("clock reply=%+v writes=%d err=%v", r, m.writes, e)
	}
	sub := le.Uint64(m.data[8:])
	if form == 1 {
		sub *= 1000
	}
	if sub >= 1e9 {
		t.Fatalf("invalid timestamp %d", sub)
	}
	return le.Uint64(m.data[:])*1e9 + sub
}
func TestClockRejectsStaleAndMalformed(t *testing.T) {
	authorized := true
	s, e := New(Config{Local: 2, Machine: 183, Master: 2, Worker: 3, Admit: func() bool { return authorized }})
	if e != nil {
		t.Fatal(e)
	}
	_ = clockRead(t, t.Context(), s, 1, 2)
	wall := clockRead(t, t.Context(), s, 0, 1)
	if wall%1000 != 0 || time.Since(time.Unix(0, int64(wall))).Abs() > time.Minute {
		t.Fatalf("bad wall value %d", wall)
	}
	for _, tc := range []struct {
		change func(*Request)
		code   uint64
	}{
		{func(q *Request) { q.Payload = q.Payload[:31] }, invalid},
		{func(q *Request) { q.Payload[8] = 2 }, invalid},
		{func(q *Request) { q.Payload[28] = 0 }, invalid},
		{func(q *Request) { q.Payload[20] = 1 }, invalid},
		{func(q *Request) { q.Payload[12] = 0 }, 14},
		{func(q *Request) { q.Method = 2 }, invalid},
		{func(q *Request) { q.TID = 8 }, denied},
	} {
		q := clockMessage(1, 2)
		tc.change(&q)
		mem := new(clockOutput)
		if r, err := s.Handle(t.Context(), q, mem); err != nil || r.Business != tc.code || mem.writes != 0 {
			t.Fatalf("bad clock request %+v => %+v %v", q, r, err)
		}
	}
	s.authority.clock.last = ^uint64(0)
	mem := new(clockOutput)
	if r, e := s.Handle(t.Context(), clockMessage(1, 2), mem); e != nil || r.Business != 5 || mem.writes != 0 {
		t.Fatalf("time went backwards %+v %v", r, e)
	}
	authorized = false
	if r, e := s.Handle(t.Context(), clockMessage(0, 2), mem); e != nil || r.Business != denied || mem.writes != 0 {
		t.Fatalf("expired authority %+v %v", r, e)
	}
}
