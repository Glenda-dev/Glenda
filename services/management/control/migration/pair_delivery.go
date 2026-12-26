package migration

import (
	"bytes"
	"context"
	"encoding/binary"
	"sync/atomic"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// DeliveryGrant is a private event-service branch, provisioned for one pair
// and one actor. The provider reserves a unique SID on the association.
// Next obtains a fresh internal request number from the caller's allocator.
// It must not reuse the control or the original business Op.
type DeliveryGrant struct {
	Actor, Partition, Branch ID
	Generation, SID          uint64
	Next                     func() Op
}

// PairDelivery lets the original event owner retain its Port and writeback
// responsibility while only the queue authority changes. No user pointers,
// Port selectors, absolute host timer readings or local register values travel on this link.
type PairDelivery struct {
	s       *PairSession
	grant   DeliveryGrant
	binding []byte
	bound   atomic.Pointer[portal.Association]
	movers  map[Ref]Registration
}

func NewPairDelivery(s *PairSession, g DeliveryGrant) (*PairDelivery, error) {
	if s == nil || g.SID == 0 || g.Next == nil && s.self == s.grant.Source {
		return nil, ErrInvalid
	}
	p := s.grant.Plan
	b := portal.Binding{Actor: portal.ID(g.Actor), Partition: portal.ID(g.Partition),
		Branch: portal.ID(g.Branch), BranchGen: g.Generation, Object: portal.Ref{ID: portal.ID(p.Y.Base.ID), Sub: p.Y.Base.Sub},
		OwnerGen: p.YGen, Protocol: "glenda.internal.WordReceipt@1.0.0", Methods: []uint32{1}}
	buf, err := b.MarshalBinary()
	if err != nil {
		return nil, err
	}
	movers := make(map[Ref]Registration)
	for i, r := range s.grant.Roster {
		if uint32(i) >= p.Wake {
			movers[r.Wait] = r
		}
	}
	return &PairDelivery{s: s, grant: g, binding: buf, movers: movers}, nil
}

func (d *PairDelivery) owns(f portal.Frame) bool {
	if f.Kind == portal.Bind {
		return bytes.Equal(f.Body, d.binding)
	}
	return f.SID == d.grant.SID
}

func (d *PairDelivery) Configure(base portal.Config) portal.Config {
	cfg := base
	cfg.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if !d.owns(f) {
			if base.Classify != nil {
				return base.Classify(p, l, f)
			}
			return portal.Deny
		}
		if Peer(p) != d.s.remote() || !f.Internal || f.Op.Epoch != d.s.grant.Source.Boot {
			return portal.Deny
		}
		if l == portal.ControlLane && f.Kind == portal.Bind {
			return portal.New
		}
		if l == portal.BusinessLane && f.Kind == portal.Invoke && f.Method == 1 {
			return portal.Progress
		}
		return portal.Deny
	}
	cfg.Handle = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if !d.owns(f) {
			if base.Handle != nil {
				return base.Handle(ctx, p, l, f)
			}
			return nil, -5
		}
		if d.s.self != d.s.grant.Destination || cfg.Classify(p, l, f) == portal.Deny || !Op(f.Op).Valid() || Op(f.Op) == d.s.grant.Operation {
			return nil, -5
		}
		a := d.s.link()
		if a == nil {
			return nil, -11
		}
		if f.Kind == portal.Bind {
			if !d.s.admit() {
				return nil, -11
			}
			d.bound.Store(a)
			return le.AppendUint64(nil, d.grant.SID), 0
		}
		if a != d.bound.Load() {
			return nil, -5
		}
		c, err := portal.ParseCall(f.Body)
		if err != nil || !c.Signature(f, 64, false, nil) || len(c.Parts) != 0 {
			return nil, -7
		}
		var w Waiter
		if _, err := binary.Decode(c.Values[:48], le, &w); err != nil {
			return nil, -7
		}
		r, ok := d.movers[w.Wait]
		if !ok || r.Waiter != w || Op(f.Op) == w.Operation ||
			le.Uint32(c.Values[52:]) != r.Expected || le.Uint64(c.Values[56:]) != r.Deadline {
			return nil, -5
		}
		intent := le.Uint32(c.Values[48:])
		if intent != 0 && (intent < uint32(Cancelled) || intent > uint32(Exited)) {
			return nil, -7
		}
		out, err := d.s.queue.settleReceived(d.s.grant.Operation, r, Outcome(intent))
		if err == control.ErrAgain {
			return nil, -11
		}
		if err != nil {
			return nil, -5
		}
		body, err := (portal.Result{Value: uint64(out)}).MarshalBinary()
		if err != nil {
			return nil, -7
		}
		return body, 0
	}
	return cfg
}

func (d *PairDelivery) send(ctx context.Context, a *portal.Association, l uint8, f portal.Frame, w Waiter) ([]byte, error) {
	op := d.grant.Next()
	if op.Epoch != d.s.grant.Source.Boot || !op.Valid() || op == d.s.grant.Operation || op == w.Operation {
		return nil, control.ErrDenied
	}
	f.Op = portal.Op(op)
	f.Remaining = portal.Unlimited
	f.Internal = true
	resp, err := a.Call(ctx, l, f)
	if err != nil {
		return nil, err
	}
	if resp.Status == -11 {
		return nil, control.ErrAgain
	}
	if resp.Status != 0 {
		return nil, portal.RemoteError(resp.Status)
	}
	return resp.Body, nil
}

// Settle may forward cancellation or expiry while the target's inactive
// registration is reserved. Results become visible only after 73 has been
// confirmed at X. An abort continues the original ticket at X.
func (d *PairDelivery) Settle(ctx context.Context, q *WordQueues, r Registration, want Outcome) (Outcome, Key, error) {
	s := d.s
	if s.self != s.grant.Source || q != s.queue || d.movers[r.Wait] != r || !r.Wait.ID.Valid() ||
		want != Pending && (want < Cancelled || want > Exited) {
		return Pending, Key{}, control.ErrDenied
	}
	if err := q.moving(s.grant.Operation, r, false); err != nil {
		return Pending, Key{}, err
	}
	a := s.link()
	if a == nil {
		return Pending, Key{}, control.ErrAgain
	}
	if a != d.bound.Load() {
		b, e := d.send(ctx, a, portal.ControlLane, portal.Frame{Kind: portal.Bind, Body: d.binding}, r.Waiter)
		if e != nil {
			return Pending, Key{}, e
		}
		if len(b) != 8 || le.Uint64(b) != d.grant.SID {
			return Pending, Key{}, control.ErrDenied
		}
		d.bound.Store(a)
	}
	v, err := binary.Append(nil, le, r.Waiter)
	if err != nil {
		return Pending, Key{}, err
	}
	v = le.AppendUint32(v, uint32(want))
	v = le.AppendUint32(v, r.Expected)
	c := portal.Call{Values: le.AppendUint64(v, r.Deadline)}
	b, err := c.MarshalBinary()
	if err != nil {
		return Pending, Key{}, err
	}
	b, err = d.send(ctx, a, portal.BusinessLane, portal.Frame{Kind: portal.Invoke, Method: 1, SID: d.grant.SID, Body: b}, r.Waiter)
	if err != nil {
		return Pending, Key{}, err
	}
	result, err := portal.ParseResult(b)
	if err != nil || !result.Fits(c) || result.Business != 0 || len(result.Payload) != 0 ||
		result.Value < uint64(Woken) || result.Value > uint64(Exited) {
		return Pending, Key{}, control.ErrDenied
	}
	if err = q.moving(s.grant.Operation, r, true); err != nil {
		return Pending, Key{}, err
	}
	return Outcome(result.Value), s.grant.Plan.Y, nil
}
