package pairtest

import (
	"context"
	"encoding/binary"
	"fmt"
	"slices"

	c "glenda/services/management/control"
	m "glenda/services/management/control/migration"
	w "glenda/services/management/wait"
	"glenda/services/network/portal"
)

type submission struct {
	t       *w.Ticket
	route   w.Route
	r       m.Registration
	area    []byte
	drained bool
}

func (h *trial) submit(p *w.Port, index uint64) (*submission, error) {
	s := &submission{r: h.registration(index), route: w.Route{Thread: h.ref(300 + index), At: h.g.Source, Run: 1, Generation: 1}}
	b := make([]byte, 64)
	le.PutUint64(b, 8)
	le.PutUint64(b[8:], s.r.Operation.Epoch)
	le.PutUint64(b[16:], s.r.Operation.Serial)
	le.PutUint64(b[24:], 10)
	le.PutUint64(b[32:], 12)
	le.PutUint64(b[52:], h.x.Start)
	method := uint16(1)
	if index == 0 {
		method = 3
		s.area = make([]byte, 112)
		le.PutUint32(s.area, w.Compare)
		le.PutUint32(s.area[24:], 16)
		le.PutUint64(s.area[96:], h.y.Start)
		le.PutUint32(s.area[104:], h.g.Plan.Move)
		le.PutUint32(s.area[108:], h.g.Plan.Compare)
		le.PutUint32(b[60:], h.g.Plan.Wake)
	} else {
		s.area = make([]byte, 96)
		le.PutUint32(s.area[4:], 1)
		le.PutUint64(s.area[8:], s.r.Deadline)
		le.PutUint32(b[60:], s.r.Expected)
	}
	le.PutUint32(b[48:], uint32(len(s.area)))
	t, fresh, e := p.Submit(w.Word, method, b, w.Grant{
		Route: s.route, Area: w.Region{Object: h.ref(400 + index), Generation: 3, Bytes: s.area},
		Check: func(v w.Command) error {
			if v.Method != method || v.Operation != s.r.Operation || v.Address != h.x.Start || v.Port != 10 || v.Memory != 12 {
				return w.Denied
			}
			return nil
		},
		Drain: func() error {
			if s.drained {
				return w.Conflict
			}
			s.drained = true
			return nil
		},
	}, 10)
	if e != nil || !fresh {
		return nil, fmt.Errorf("submit %d: %t %v", index, fresh, e)
	}
	s.t = t
	if index != 0 {
		if e = t.WordStep(h.q, s.r.Wait, 5, h.x, 10, m.Pending); e != c.ErrAgain {
			return nil, fmt.Errorf("queue %d: %v", index, e)
		}
	}
	return s, nil
}

func (h *trial) hold(s *submission) (func() error, error) {
	src, dst := h.g.Source, h.g.Destination
	// Each ticket owns a distinct route decision and migration proof.
	index := s.r.Wait.ID.Serial
	held := h.op(700 + index)
	root := h.ref(700 + index)
	proof := false
	authorize := func(p c.Peer, q m.Request) bool { return p == src && q.Object == root && q.Op == held }
	machine, e := m.NewMachine(m.Options{Family: m.WaitFamily, Root: root, Self: src, Owner: src, Coordinator: src, Generation: 1, Capacity: 1, Hooks: m.Hooks{
		Authorize: authorize, Admit: authorize, Proof: func(p c.Peer, q m.Request) bool { return authorize(p, q) && (q.Method == 70 || proof) },
		Hold: s.t.Hold, Route: s.t.Route,
	}})
	if e != nil {
		return nil, e
	}
	q := m.Request{Method: 70, Op: held, Object: root, Expected: 1, Body: m.HoldWait{Thread: s.route.Thread, Operation: s.r.Operation, From: src, To: dst, RunGen: 1}}
	for range 2 {
		if st, e := machine.Apply(src, q, nil); e != nil || st.Phase != c.Draining {
			return nil, fmt.Errorf("hold route: %+v %v", st, e)
		}
	}
	q.Method = 71
	q.Body = m.RouteWait{Choice: m.Choice{Decision: c.Commit}, ThreadOp: h.ref(800 + index).ID, RunGen: 2}
	if _, e = machine.Apply(src, q, nil); e != c.ErrAgain {
		return nil, fmt.Errorf("missing route proof: %v", e)
	}
	return func() error {
		proof = true
		for range 2 {
			st, e := machine.Apply(src, q, nil)
			if e != nil || st.Phase != c.Active || st.Peer != dst || st.Generation != 2 {
				return fmt.Errorf("route: %+v %v", st, e)
			}
		}
		s.route.At, s.route.Run, s.route.Generation = dst, 2, 2
		return nil
	}, nil
}

func (h *trial) run(ctx context.Context) error {
	sess := w.Session{Ref: h.ref(500), Generation: 1}
	port, e := w.NewPort(h.ref(501), sess, 6)
	if e != nil {
		return e
	}
	var items [6]*submission
	for i := range items {
		items[i], e = h.submit(port, uint64(i))
		if e != nil {
			return e
		}
	}
	requeue := items[0]
	x, y := h.g.Plan.X, h.g.Plan.Y
	d := h.s.Driver(ctx)
	call := func() error { return requeue.t.Requeue(h.q, h.g.Operation, h.x, h.y, d) }
	if e = retry(ctx, call); e != portal.RemoteError(-20) {
		return fmt.Errorf("72 expected unknown: %v", e)
	}
	if h.reads.Load() != 5 {
		return fmt.Errorf("early comparison")
	}
	first := "X"
	if m.FirstKey(h.g.Plan) == y {
		first = "Y"
		// The deliberately suppressed 72 is for the first key in this
		// order. The caller has not yet attempted the second reservation.
		if _, pos, e := h.q.Position(items[1].r.Waiter); e != nil || pos != 1 {
			return fmt.Errorf("X fenced before acknowledgement of Y: %d %v", pos, e)
		}
		req := m.Request{Method: 72, Op: h.g.Operation, Object: x.Base, Expected: 8, Body: h.g.Plan}
		if e = retry(ctx, func() error { return d.Invoke(req, nil) }); e != nil {
			return e
		}
	}
	if _, _, e := h.q.Position(items[1].r.Waiter); e != c.ErrAgain {
		return fmt.Errorf("X never closed: %v", e)
	}
	if e = h.unrelated(); e != nil {
		return e
	}
	var routes [6]func() error
	for _, i := range []int{4, 2, 3} {
		if i != 4 && h.abort() {
			continue
		}
		routes[i], e = h.hold(items[i])
		if e != nil {
			return e
		}
	}
	if !h.abort() {
		for i, want := range []m.Outcome{m.Cancelled, m.Pending} {
			s := items[i+2]
			// The same relative deadline expires at tick 15. Cancellation
			// reaches waiter 2 first, expiry reaches waiter 3 first.
			now := uint64(14 + i)
			if e = s.t.WordStep(h.q, s.r.Wait, 5, h.x, now, want); e != c.ErrAgain {
				return fmt.Errorf("source intent %d: %v", i, e)
			}
			if e = s.t.TransferredWordStep(ctx, h.d, now, m.Pending); e != c.ErrAgain {
				return fmt.Errorf("reserved intent %d: %v", i, e)
			}
		}
	}
	st, e := d.Query()
	if e != nil || st.Phase != c.Prepared {
		return fmt.Errorf("query 72: %+v %v", st, e)
	}
	if h.abort() {
		h.word.Store(0)
	} else if e = h.compete(ctx, items[2:5]); e != nil {
		return e
	}
	if e = retry(ctx, call); e != portal.RemoteError(-20) {
		return fmt.Errorf("73 expected unknown: %v", e)
	}
	if h.reads.Load() != comparisons {
		return fmt.Errorf("missing final comparison")
	}
	if _, e := h.q.Wake(h.op(80), x, 8, 5); e != c.ErrAgain {
		return fmt.Errorf("unconfirmed wake: %v", e)
	}
	if !h.abort() {
		if e = items[4].t.TransferredWordStep(ctx, h.d, 16, m.Pending); e != c.ErrAgain {
			return fmt.Errorf("unconfirmed result: %v", e)
		}
		if e = items[1].t.WordStep(h.q, items[1].r.Wait, 5, h.x, 16, m.Pending); e != c.ErrAgain {
			return fmt.Errorf("unconfirmed source: %v", e)
		}
	}
	st, e = d.Query()
	local, err := h.s.Inspect()
	if e != nil || err != nil || st != local || st.Phase != c.Settled && !h.abort() || st.Phase != c.Aborted && h.abort() {
		return fmt.Errorf("query 73: %+v %v %+v %v", st, e, local, err)
	}
	if _, e := h.q.Wake(h.op(80), x, 8, 5); e != c.ErrAgain {
		return fmt.Errorf("query reopened X")
	}
	if e = retry(ctx, call); e != nil {
		return fmt.Errorf("73 replay: %w", e)
	}
	if e = call(); e != nil || h.reads.Load() != comparisons {
		return fmt.Errorf("repeated comparison: %v", e)
	}
	want := uint32(1)
	if h.abort() {
		want = 5
	}
	if n, e := h.q.Wake(h.op(80), x, 8, 5); n != want || e != nil {
		return fmt.Errorf("X replay %d %v", n, e)
	}
	if n, e := h.q.Wake(h.op(83), x, 8, 5); n != 0 || e != nil {
		return fmt.Errorf("X remaining %d %v", n, e)
	}
	for i, s := range items[1:] {
		remote := !h.abort() && i >= 1 && i <= 3
		step := func() error {
			if remote {
				return s.t.TransferredWordStep(ctx, h.d, 16, m.Pending)
			}
			return s.t.WordStep(h.q, s.r.Wait, 5, h.x, 16, m.Pending)
		}
		if e = retry(ctx, step); e != nil {
			return fmt.Errorf("winner %d: %w", i, e)
		}
		if e = step(); e != nil {
			return fmt.Errorf("winner replay: %w", e)
		}
		snap, _, e := s.t.Snapshot(16)
		key := x
		if remote {
			key = y
		}
		wire, _ := binary.Append(nil, le, key)
		if e != nil || !slices.Equal(snap.Detail, le.AppendUint64(wire, 0)) || snap.Stage != 4 {
			return fmt.Errorf("wait position %d: %v", i, e)
		}
	}
	if e = h.claim(port, sess, items[:], routes); e != nil {
		return e
	}
	h.log("GLENDA:PAIR source case=%d peer=%d boot=%d op=%d:%d first=%s mode=%d cmp=%d phase=%d progress=%d x-wake=%d route=70,71 claims=6 drains=6 stale=denied unrelated=1", h.id, h.g.Destination.Node, h.g.Destination.Boot, h.g.Operation.Epoch, h.g.Operation.Serial, first, h.g.Mode, h.reads.Load(), st.Phase, st.Progress, want)
	return nil
}

func (h *trial) claim(p *w.Port, sess w.Session, items []*submission, routes [6]func() error) error {
	take := h.op(600)
	batch, events, e := p.Take(sess, take, len(items))
	if e != nil || len(events) != len(items) {
		return fmt.Errorf("take %v %d", e, len(events))
	}
	count := 0
	for i, s := range items {
		outcome := int32(0)
		errno := uint32(0)
		result := int64(0)
		switch {
		case i == 0 && h.abort():
			result, errno = -1, 11
		case i == 0:
			result = 4
		case i == 2 && !h.abort():
			outcome = -13
		case i == 3 && !h.abort():
			result, errno = -1, 110
		}
		ev, done := s.t.Query()
		want := m.Event{Operation: s.r.Operation, Kind: 2, Outcome: outcome}
		if outcome == 0 {
			want.Value = 1
		}
		if !s.drained || !done || ev != want || int64(le.Uint64(s.area[64:])) != result || le.Uint32(s.area[72:]) != errno {
			return fmt.Errorf("completion %d %v %v %v", i, s.drained, ev, want)
		}
		j := slices.Index(events, ev)
		if j < 0 {
			return fmt.Errorf("missing event %d", i)
		}
		claim, e := p.Save(sess, batch, j)
		if e != nil || claim.Event != ev {
			return fmt.Errorf("save %d: %v", i, e)
		}
		deliver := func(got m.Event) error {
			if got != ev {
				return w.Conflict
			}
			count++
			return nil
		}
		if release := routes[i]; release != nil {
			old := s.route
			if s.t.Dispatch(old, deliver) != w.Denied {
				return fmt.Errorf("dispatched while held")
			}
			if e = release(); e != nil {
				return e
			}
			if s.t.Dispatch(old, deliver) != w.Denied {
				return fmt.Errorf("old route dispatched")
			}
		}
		for range 2 {
			if e = s.t.Dispatch(s.route, deliver); e != nil {
				return e
			}
		}
		if !h.abort() && routes[i] != nil {
			if s.route.Run != 2 || s.route.Generation != 2 || s.route.At != h.g.Destination || count != i+1 {
				return fmt.Errorf("wrong held dispatch %d", i)
			}
			h.log("GLENDA:C4 source case=%d waiter=%d op=%d:%d route=70,71 generation=%d old=denied outcome=%d result=%d errno=%d dispatch=1", h.id, i, s.r.Operation.Epoch, s.r.Operation.Serial, s.route.Generation, outcome, result, errno)
		}
	}
	if e = p.Ack(sess, take, batch); e != nil || count != len(items) {
		return fmt.Errorf("ack %v dispatches %d", e, count)
	}
	if _, _, e = p.Take(sess, h.op(601), 6); e != c.ErrAgain {
		return fmt.Errorf("double completion: %v", e)
	}
	return nil
}
