package migration

import (
	"context"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// The optional wake method uses the shared object and owner generation
// already bound on this delivery branch. A fresh transport operation carries
// the original business operation, so a lost answer cannot wake a second set.
func (d *PairDelivery) Wake(ctx context.Context, key Key, generation uint64, op Op, count uint32) (uint32, error) {
	s := d.s
	g := &s.grant
	if op.Epoch != d.grant.WakeEpoch || s.self != g.Source || !s.admit() || key != g.Plan.Y ||
		generation != g.Plan.YGen || !op.Valid() || d.reserved[op] {
		return 0, control.ErrDenied
	}
	if err := s.queue.canWakeSplit(g.Operation, false, g.Plan); err != nil {
		return 0, err
	}
	w := Waiter{Operation: op}
	a, err := d.association(ctx, w)
	if err != nil {
		return 0, err
	}
	v := le.AppendUint64(nil, op.Epoch)
	v = le.AppendUint64(v, op.Serial)
	v = le.AppendUint64(v, key.Position)
	v = le.AppendUint64(v, generation)
	c := portal.Call{Values: le.AppendUint32(v, count)}
	body, err := c.MarshalBinary()
	if err != nil {
		return 0, err
	}
	b, err := d.send(ctx, a, portal.BusinessLane, portal.Frame{
		Kind: portal.Invoke, Method: 2, SID: d.grant.SID, Body: body,
	}, w)
	if err != nil {
		return 0, err
	}
	result, err := portal.ParseResult(b)
	if err != nil || !result.Fits(c) || result.Business != 0 || len(result.Payload) != 0 ||
		result.Value > uint64(count) {
		return 0, control.ErrDenied
	}
	return uint32(result.Value), nil
}

// A split cannot transition away from an accepted terminal decision.
// Wake rechecks the key generation while modifying the queue.
func (q *WordQueues) canWakeSplit(op Op, receiver bool, plan PreparePair) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	p := q.pairs[op]
	if p == nil || p.remote == nil || p.remote.receiving != receiver || p.request != plan {
		return control.ErrDenied
	}
	if !p.closed {
		return control.ErrAgain
	}
	if p.decision.Choice.Decision != control.Commit || p.decision.Moved == 0 {
		return control.ErrDenied
	}
	if !receiver && !p.remote.confirmed {
		return control.ErrAgain
	}
	return nil
}

func (d *PairDelivery) handleWake(f portal.Frame) ([]byte, int32) {
	s := d.s
	g := &s.grant
	if d.grant.WakeEpoch == 0 || s.self != g.Destination || !s.admit() {
		return nil, -5
	}
	c, err := portal.ParseCall(f.Body)
	if err != nil || !c.Signature(f, 36, false, nil) || len(c.Parts) != 0 {
		return nil, -7
	}
	v := c.Values
	op := Op{Epoch: le.Uint64(v), Serial: le.Uint64(v[8:])}
	if !op.Valid() || op.Epoch != d.grant.WakeEpoch || d.reserved[op] || op == Op(f.Op) ||
		le.Uint64(v[16:]) != g.Plan.Y.Position || le.Uint64(v[24:]) != g.Plan.YGen {
		return nil, -5
	}
	if err = s.queue.canWakeSplit(g.Operation, true, g.Plan); err != nil {
		if err == control.ErrAgain {
			return nil, -11
		}
		return nil, -5
	}
	n, err := s.queue.Wake(op, g.Plan.Y, g.Plan.YGen, le.Uint32(v[32:]))
	if err == control.ErrAgain {
		return nil, -11
	}
	if err != nil {
		return nil, -5
	}
	result, err := (portal.Result{Value: uint64(n)}).MarshalBinary()
	if err != nil {
		return nil, -7
	}
	return result, 0
}
