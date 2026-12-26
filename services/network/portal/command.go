package portal

import (
	"context"
	"slices"
	"time"
)

// Command wraps the original MEMBER or CONTROL body in the section 5.2
// encoding. Call remains the lower-level interface for already encoded frames.
func (a *Association) Command(ctx context.Context, f Frame) (Frame, error) {
	if f.Kind != MemberMessage && f.Kind != Control || f.Kind == Control && (!f.Internal || len(f.Body) < 32) {
		return Frame{}, ErrProtocol
	}
	start := time.Now()
	b, err := a.encode(ctx, f, f.Body)
	if err != nil {
		return Frame{}, err
	}
	f.Body = b
	if f.Remaining != 0 && f.Remaining != Unlimited {
		elapsed := uint64(time.Since(start))
		if elapsed >= f.Remaining {
			return Frame{}, context.DeadlineExceeded
		}
		f.Remaining -= elapsed
	}
	r, err := a.Call(ctx, ControlLane, f)
	if err != nil || r.Status != 0 || len(r.Body) == 0 {
		return r, err
	}
	r.Body, err = a.decode(r)
	if err != nil {
		return Frame{}, err
	}
	return r, nil
}
func (a *Association) encode(ctx context.Context, parent Frame, data []byte) ([]byte, error) {
	if len(data) > MaxRecord {
		return nil, ErrProtocol
	}
	if len(data) <= MaxFrame-HeaderSize-4 {
		b := make([]byte, 4+len(data))
		copy(b[4:], data)
		return b, nil
	}
	t := Transfer{Purpose: 4, Mode: 1, Bytes: uint64(len(data)), Context: ID{parent.Op.Epoch, parent.Op.Serial}}
	if parent.Kind == MemberMessage {
		if a.cfg.MemberOp == nil {
			return nil, ErrDenied
		}
		op, err := a.cfg.MemberOp()
		if err != nil {
			return nil, err
		}
		parent.Op = op
		parent.Internal = true
		t.Purpose = 5
		t.Context = ID{op.Epoch, op.Serial}
	}
	token, e := a.Copy(ctx, parent, t, data)
	if e != nil {
		return nil, e
	}
	b := make([]byte, 28)
	le.PutUint32(b, 1)
	putToken(b[4:], token)
	le.PutUint64(b[20:], t.Bytes)
	return b, nil
}
func (a *Association) decode(f Frame) ([]byte, error) {
	b := f.Body
	if len(b) < 4 {
		return nil, ErrProtocol
	}
	switch le.Uint32(b) {
	case 0:
		return b[4:], nil
	case 1:
		if len(b) != 28 {
			return nil, ErrProtocol
		}
		r := &a.inbound
		r.mu.Lock()
		defer r.mu.Unlock()
		s := r.lookup(getToken(b[4:]))
		if s == nil || s.phase != 2 || !s.internal || s.sid != 0 || s.request.Bytes != le.Uint64(b[20:]) {
			return nil, ErrDenied
		}
		if f.Kind == MemberMessage {
			if s.request.Purpose != 5 {
				return nil, ErrDenied
			}
		} else if f.Kind != Control || s.request.Purpose != 4 || s.op != f.Op || s.request.Context != (ID{f.Op.Epoch, f.Op.Serial}) {
			return nil, ErrDenied
		}
		data := slices.Clone(s.data)
		r.drop(s)
		return data, nil
	}
	return nil, ErrProtocol
}
func (a *Association) handleCommand(ctx context.Context, f Frame) ([]byte, int32) {
	data, e := a.decode(f)
	if e != nil {
		return nil, statusOf(e)
	}
	if f.Kind == Control && (!f.Internal || len(data) < 32) {
		return nil, -7
	}
	f.Body = data
	body, status := a.cfg.Command(ctx, a.Peer(), ControlLane, f)
	if status != 0 || len(body) == 0 {
		return nil, status
	}
	if ctx.Err() != nil {
		return nil, -20
	}
	b, e := a.encode(ctx, f, body)
	if e != nil {
		return nil, -20
	}
	return b, 0
}
