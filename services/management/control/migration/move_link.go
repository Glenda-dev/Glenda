package migration

import (
	"context"
	"crypto/sha256"
	"errors"
	"time"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

func (m *Move) isMove(f portal.Frame) bool {
	base := m.cfg.base()
	return f.Internal && f.SID == 0 && f.Op.Serial >= base && f.Op.Serial <= base+growthBase+2*growthMax && (f.Kind == portal.Bulk || f.Kind == portal.Control)
}
func (s *moveSession) object(op Op) *moveObject {
	if op.Epoch != s.source.Boot {
		return nil
	}
	i := op.Serial - s.cfg.base()
	if i == 0 {
		return s.thread
	}
	if i <= uint64(len(s.regions)) {
		return s.regions[i-1]
	}
	return s.growthObject(i)
}
func (x *moveObject) transfer(n uint64) portal.Transfer {
	return portal.Transfer{Purpose: 4, Mode: 1, Bytes: n, Context: portal.ID(x.root.ID)}
}
func (m *Move) Configure(base portal.Config) portal.Config {
	c := base
	c.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if !m.isMove(f) {
			if base.Classify != nil {
				return base.Classify(p, l, f)
			}
			return portal.Deny
		}
		if p.Node != 3-m.cfg.Local || p.Boot == 0 {
			return portal.Deny
		}
		if l == portal.BusinessLane && f.Kind == portal.Bulk {
			return portal.New
		}
		if l != portal.ControlLane || f.Kind != portal.Control {
			return portal.Deny
		}
		switch f.Method {
		case 7, 52, 53, 61, 62, 63:
			return portal.Progress
		case 50, 51, 60:
			return portal.New
		}
		return portal.Deny
	}
	c.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if !m.isMove(f) {
			return base.Authorize != nil && base.Authorize(p, f, t)
		}
		s := m.session.Load()
		if s == nil || m.cfg.Local != 2 || Peer(p) != s.source || !s.live(m.link()) || !m.cfg.Admit() {
			return false
		}
		x := s.object(Op(f.Op))
		if x == nil {
			return false
		}
		n := uint64(136)
		if x == s.thread {
			n = 536 + m.cfg.Profile[2]
		}
		if t != x.transfer(n) {
			return m.cfg.PrivateMode != 0 && x != s.thread && x.seq == 0 &&
				x.copy.permits(x, t, m.cfg.PrivateMode)
		}
		if x.seq != 0 {
			return s.active()
		}
		state, e := s.thread.machine.Inspect(s.thread.op)
		return e == nil && (state.Phase == control.Prepared || state.Phase == control.Draining)
	}
	c.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if !m.isMove(f) {
			if base.Command != nil {
				return base.Command(ctx, p, l, f)
			}
			return nil, -5
		}
		s := m.session.Load()
		if s == nil {
			return nil, -11
		}
		if l != portal.ControlLane || Peer(p) != s.remote() {
			return nil, -5
		}
		b, e := s.receive(f)
		// Wake the local runner even if the diagnostic below discards the
		// receipt. A 53 awaiting independent confirmation is also a reason
		// to recheck the decision. Hints never replace that check.
		if e == nil && f.Method != 7 || e == control.ErrAgain && f.Method == 53 {
			select {
			case s.progress <- struct{}{}:
			default:
			}
		}
		switch e {
		case nil:
			if m.cfg.Faults && f.Method < uint32(len(s.discarded)) {
				lost := &s.discarded[f.Method]
				if lost.CompareAndSwap(0, f.Op.Serial) {
					m.cfg.Log("GLENDA:MOVE UNKNOWN node=%d method=%d op=%d:%d", m.cfg.Local, f.Method, f.Op.Epoch, f.Op.Serial)
					return nil, -20
				}
				if lost.CompareAndSwap(f.Op.Serial, ^uint64(0)) {
					st, _ := control.ParseState(b)
					m.cfg.Log("GLENDA:MOVE reconciled node=%d method=%d op=%d:%d phase=%d generation=%d", m.cfg.Local, f.Method, f.Op.Epoch, f.Op.Serial, st.Phase, st.Generation)
				}
			}
			return b, 0
		case ErrInvalid:
			return nil, -7
		case control.ErrAgain:
			return nil, -11
		default:
			return nil, -5
		}
	}
	return c
}
func (s *moveSession) receive(f portal.Frame) ([]byte, error) {
	a := s.link()
	x := s.object(Op(f.Op))
	if !s.live(a) || x == nil {
		return nil, control.ErrDenied
	}
	if f.Method == 7 {
		q, e := control.ParseRequest(7, x.op, f.Body)
		if e != nil {
			return nil, e
		}
		return x.machine.Handle(s.remote(), q)
	}
	q, e := ParseCommand(f)
	if e != nil || q.Object != x.root || q.Expected != x.expected() {
		return nil, ErrInvalid
	}
	var b Block
	switch v := q.Body.(type) {
	case StageThread:
		b = v.Context
	case PrepareMap:
		b = v.Entry
	case PublishMap:
		b = v.Entry
	case PrepareThread, ReportThread, DecideThread, ReportMap, SealMap:
	default:
		return nil, control.ErrDenied
	}
	// A new extent reuses one immutable seal from PrepareMap through
	// PublishMap under the same Op and association.
	retain := x.seq != 0 && !x.removal && f.Method == 60
	st, e := x.contents.apply(a, x.machine, s.remote(), f, q, b, x.transfer(b.Bytes), retain)
	if e != nil {
		return nil, e
	}
	if x.seq != 0 && s.cfg.Local == 2 && (f.Method == 60 && !x.removal || f.Method == 62 && x.removal) {
		s.reportGrowth(x)
	}
	return st.Bytes(), nil
}
func (x *moveObject) request(method uint32, body any) Request {
	return Request{method, x.op, x.root, x.expected(), body}
}
func (s *moveSession) send(ctx context.Context, x *moveObject, method uint32, body any, data []byte) (State, error) {
	if method != 7 && (method < 50 || method > 53) && (method < 60 || method > 63) {
		return State{}, ErrInvalid
	}
	a := s.link()
	if !s.live(a) {
		return State{}, control.ErrAgain
	}
	var f portal.Frame
	var e error
	if method == 7 {
		q := control.Request{Method: 7, Object: x.root, Expected: 1, Op: x.op, Family: x.machine.cfg.Family}
		f = portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(q.Op), Method: 7, Remaining: portal.Unlimited}
		f.Body, e = q.MarshalBinary()
	} else {
		if len(data) > 0 {
			part := &x.contents
			parent := portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(x.op), Method: method, Remaining: portal.Unlimited}
			if part.sender != a {
				token, err := a.Copy(ctx, parent, x.transfer(uint64(len(data))), data)
				if err != nil {
					return State{}, err
				}
				part.sender = a
				part.sent = Block{Token(token), uint64(len(data)), sha256.Sum256(data)}
				if s.counts != nil {
					s.counts.transferred.Add(uint64(len(data)))
				}
			}
			b := part.sent
			if !b.Matches(data) {
				return State{}, control.ErrDenied
			}
			switch method {
			case 51:
				body = StageThread{s.mapSeq, b}
			case 63:
				body = PublishMap{Choice{Decision: control.Commit}, x.seq, 1, b}
			case 60:
				body = PrepareMap{max(1, x.seq), 1, b}
			default:
				return State{}, ErrInvalid
			}
		}
		f, e = x.request(method, body).Command(portal.Unlimited)
	}
	if e != nil {
		return State{}, e
	}
	if s.counts != nil {
		s.counts.methods[method].Add(1)
		s.counts.controlBytes.Add(uint64(portal.HeaderSize + 4 + len(f.Body)))
	}
	f, e = a.Command(ctx, f)
	if e != nil {
		return State{}, e
	}
	if f.Status != 0 {
		return State{}, portal.RemoteError(f.Status)
	}
	return control.ParseStateFor(x.machine.cfg.Family, f.Body)
}
func retry(ctx context.Context, work func() error) error {
	return retryUntil(ctx, nil, work)
}

// A registered backing fragment belongs to one association. A new
// connection can reconcile commands, but cannot identify that reservation.
func retryUntil(ctx context.Context, closed <-chan struct{}, work func() error) error {
	return retryPaced(ctx, closed, nil, 5*time.Millisecond, work)
}

func (s *moveSession) await(ctx context.Context, work func() error) error {
	return retryPaced(ctx, nil, s.progress, 250*time.Microsecond, work)
}

func retryPaced(ctx context.Context, closed, progress <-chan struct{}, delay time.Duration, work func() error) error {
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		select {
		case <-closed:
			return portal.ErrClosed
		default:
		}
		e := work()
		if e == nil {
			return nil
		}
		if closed != nil && (errors.Is(e, portal.ErrClosed) || errors.Is(e, portal.ErrUnknown) || e == portal.RemoteError(-20)) {
			return e
		}
		if !errors.Is(e, control.ErrAgain) && !errors.Is(e, portal.ErrClosed) && !errors.Is(e, portal.ErrUnknown) && !errors.Is(e, portal.ErrCredit) && e != portal.RemoteError(-11) && e != portal.RemoteError(-20) {
			return e
		}
		timer := time.NewTimer(delay)
		select {
		case <-ctx.Done():
			timer.Stop()
			return ctx.Err()
		case <-closed:
			timer.Stop()
			return portal.ErrClosed
		case <-progress:
			timer.Stop()
		case <-timer.C:
			delay = min(5*time.Millisecond, delay*2)
		}
	}
}
func (s *moveSession) rpc(ctx context.Context, x *moveObject, method uint32, body any, data []byte) error {
	return s.await(ctx, func() error { _, e := s.send(ctx, x, method, body, data); return e })
}

// apply borrows the contents of one immutable Portal seal on one
// association. Only a matching original receipt can outlive the borrow.
func (part *moveBlock) apply(a *portal.Association, machine *Machine, peer Peer, f portal.Frame, q Request, b Block, t portal.Transfer, retain bool) (State, error) {
	var data []byte
	if b != (Block{}) {
		if !part.rx.TryLock() {
			return State{}, control.ErrAgain
		}
		defer part.rx.Unlock()
		if part.receiver == a {
			if part.received != b {
				return State{}, control.ErrDenied
			}
		} else {
			token := portal.Token(b.Token)
			sealed, err := a.Take(token, f, t)
			if err != nil {
				return State{}, control.ErrDenied
			}
			if !b.Matches(sealed) {
				a.Finish(token)
				return State{}, ErrInvalid
			}
			if part.sealed != nil {
				part.receiver.Finish(portal.Token(part.received.Token))
			}
			part.receiver = a
			part.received = b
			part.sealed = sealed
		}
		data = part.sealed
	}
	st, err := machine.Apply(peer, q, data)
	if data != nil && err != control.ErrAgain && !(retain && err == nil) {
		a.Finish(portal.Token(b.Token))
		part.sealed = nil
	}
	return st, err
}
