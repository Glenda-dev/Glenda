package asyncfile

import (
	"context"
	"crypto/sha256"
	"glenda/services/management/control"
	"glenda/services/management/control/migration"
	"glenda/services/network/portal"
	"time"
)

func portTransfer(f portal.Frame) bool {
	return f.SID == 0 && f.Internal && (f.Op.Serial == handoffID || f.Op.Serial == handoffID+1) && (f.Kind == portal.Control || f.Kind == portal.Bulk)
}
func (h *Handoff) Configure(base portal.Config) portal.Config {
	c := base
	c.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if !portTransfer(f) {
			if base.Classify != nil {
				return base.Classify(p, l, f)
			}
			return portal.Deny
		}
		if p.Node != 3-h.e.cfg.Local || p.Boot == 0 {
			return portal.Deny
		}
		if l == portal.BusinessLane && f.Kind == portal.Bulk {
			return portal.New
		}
		if l != portal.ControlLane || f.Kind != portal.Control {
			return portal.Deny
		}
		switch f.Method {
		case 20, 21, 70:
			return portal.New
		case 7, 22, 23, 24, 71:
			return portal.Progress
		}
		return portal.Deny
	}
	c.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if !portTransfer(f) {
			return base.Authorize != nil && base.Authorize(p, f, t)
		}
		return h.prepared.Load() && h.e.cfg.Local == 2 && control.Peer(p) == h.plan.From && control.Op(f.Op) == h.op() && t.Bytes <= 4096 && t == h.transfer(t.Bytes) && h.cfg.Admit() && h.live(h.e.link())
	}
	c.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if !portTransfer(f) {
			if base.Command != nil {
				return base.Command(ctx, p, l, f)
			}
			return nil, -5
		}
		if !h.prepared.Load() {
			return nil, -11
		}
		a := h.e.link()
		if !h.live(a) || a.Peer() != p || l != portal.ControlLane {
			return nil, -5
		}
		b, err := h.handle(control.Peer(p), f)
		switch err {
		case nil:
			if h.cfg.Faults && f.Method < 80 && h.lost[f.Method].CompareAndSwap(false, true) {
				h.e.cfg.Log("GLENDA:PORT UNKNOWN node=%d method=%d op=%d:%d", h.e.cfg.Local, f.Method, f.Op.Epoch, f.Op.Serial)
				return nil, -20
			}
			return b, 0
		case control.ErrAgain:
			return nil, -11
		case control.ErrInvalid:
			return nil, -7
		default:
			return nil, -5
		}
	}
	return c
}
func (h *Handoff) handle(p control.Peer, f portal.Frame) ([]byte, error) {
	if !h.mu.TryLock() {
		return nil, control.ErrAgain
	}
	defer h.mu.Unlock()
	if f.Method == 70 || f.Method == 71 {
		q, err := migration.ParseCommand(f)
		if err != nil {
			return nil, err
		}
		st, err := h.route.Apply(p, q, nil)
		if err != nil {
			return nil, err
		}
		return st.Bytes(), nil
	}
	q, err := control.ParseRequest(f.Method, control.Op(f.Op), f.Body)
	if err != nil {
		return nil, err
	}
	b, err := h.active.Handle(p, q)
	if err == nil {
		if q.Method == 23 {
			h.final = q
		}
		if q.Method == 24 {
			h.settled.Store(true)
		}
	}
	return b, err
}
func again(ctx context.Context, f func() error) error {
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		err := f()
		if err != control.ErrAgain && err != portal.ErrUnknown && err != portal.ErrClosed && err != portal.ErrCredit && err != portal.RemoteError(-11) && err != portal.RemoteError(-20) {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(5 * time.Millisecond):
		}
	}
}
func (h *Handoff) call(ctx context.Context, q control.Request) (control.State, error) {
	var out control.State
	var last *portal.Association
	err := again(ctx, func() error {
		a := h.e.link()
		if !h.live(a) {
			return control.ErrAgain
		}
		f := portal.Frame{Kind: portal.Control, Method: q.Method, Op: portal.Op(q.Op), Internal: true, Remaining: portal.Unlimited}
		if q.Method == 21 && a != last {
			token, e := a.Copy(ctx, f, h.transfer(q.Bytes), h.staged)
			if e != nil {
				return e
			}
			q.Data = control.Token(token)
			last = a
		}
		var e error
		if q.Method == 70 || q.Method == 71 {
			f, e = h.routeRequest(q.Method).Command(portal.Unlimited)
		} else {
			f.Body, e = q.MarshalBinary()
		}
		if e != nil {
			return e
		}
		r, e := a.Command(ctx, f)
		if e != nil {
			return e
		}
		if r.Status != 0 {
			return portal.RemoteError(r.Status)
		}
		out, e = control.ParseState(r.Body)
		return e
	})
	return out, err
}
func (h *Handoff) routeBoth(ctx context.Context, n uint32) error {
	q := h.routeRequest(n)
	if err := again(ctx, func() error { _, err := h.route.Apply(h.plan.From, q, nil); return err }); err != nil {
		return err
	}
	_, err := h.call(ctx, h.request(n))
	return err
}
func (h *Handoff) PrepareMove(ctx context.Context, plan migration.Plan) error {
	if err := h.initialize(plan); err != nil {
		return err
	}
	if h.e.cfg.Local == 2 {
		return h.receivePort(ctx)
	}
	if err := h.routeBoth(ctx, 70); err != nil {
		return err
	}
	q := h.begin()
	h.mu.Lock()
	err := h.active.Start(q)
	h.mu.Unlock()
	if err != nil {
		return err
	}
	if _, err = h.call(ctx, q); err != nil {
		return err
	}
	h.mu.Lock()
	err = h.active.Stop(h.op())
	h.mu.Unlock()
	if err != nil {
		return err
	}
	part := h.request(21)
	part.Bytes = uint64(len(h.staged))
	if _, err = h.call(ctx, part); err != nil {
		return err
	}
	seal := h.request(22)
	seal.Count = 1
	seal.Total = part.Bytes
	seal.Digest = sha256.Sum256(h.staged)
	state, err := h.call(ctx, seal)
	if err != nil {
		return err
	}
	h.mu.Lock()
	err = h.active.TargetPrepared(plan.To, seal, state)
	var decide control.Request
	if err == nil {
		decide, err = h.active.Decide(h.op(), control.Commit)
	}
	h.mu.Unlock()
	if err != nil {
		return err
	}
	h.e.cfg.Log("GLENDA:PORT decided owner=2 generation=2 digest=%x", seal.Digest)
	if _, err = h.call(ctx, decide); err != nil {
		return err
	}
	return again(ctx, func() error {
		if h.settled.Load() {
			return nil
		}
		return control.ErrAgain
	})
}
func (h *Handoff) receivePort(ctx context.Context) error {
	if err := again(ctx, func() error {
		h.mu.Lock()
		defer h.mu.Unlock()
		if h.final.Method != 23 {
			return control.ErrAgain
		}
		if h.final.Decision != control.Commit {
			return control.ErrDenied
		}
		return nil
	}); err != nil {
		return err
	}
	query := h.request(7)
	query.Family = control.Ownership
	st, err := h.call(ctx, query)
	if err != nil {
		return err
	}
	if st.Peer != h.plan.To || st.Generation != 2 || st.Phase != control.Decided {
		return control.ErrDenied
	}
	h.mu.Lock()
	_, err = h.active.Activate(h.op())
	result := h.request(24)
	result.NewGen = 2
	result.Digest = h.final.Digest
	h.mu.Unlock()
	if err != nil {
		return err
	}
	st, err = h.call(ctx, result)
	if err != nil {
		return err
	}
	if st.Phase != control.Settled || st.Generation != 2 || st.Peer != h.plan.To {
		return control.ErrDenied
	}
	h.settled.Store(true)
	return nil
}
func (h *Handoff) CommitMove(ctx context.Context, plan migration.Plan) error {
	if !h.prepared.Load() || !h.settled.Load() || h.plan != plan {
		return control.ErrDenied
	}
	h.committed.Store(true)
	if h.e.cfg.Local == 1 {
		return h.routeBoth(ctx, 71)
	}
	if err := again(ctx, func() error {
		if !h.routed.Load() {
			return control.ErrAgain
		}
		return nil
	}); err != nil {
		return err
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	if !h.active.Serving(2) {
		return control.ErrDenied
	}
	image, ok := h.decode(h.staged)
	if !ok {
		return control.ErrDenied
	}
	return h.publish(image)
}
