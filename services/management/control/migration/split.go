package migration

import (
	"slices"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// Split ownership uses two independent queue instances. The event owner
// supplies a bounded, immutable roster of previously admitted registrations
// including original operation, return identity and deadline. A wire list
// alone can never create a wait or grant permission to signal it.
type splitPair struct {
	receiving bool
	roster    []Registration
	confirmed bool
}

// FirstKey returns the global unsigned order used when the two keys belong
// to different queue owners. Neither owner holds a mutex over the network.
func FirstKey(v PreparePair) Key {
	if compareKey(v.X, v.Y) < 0 {
		return v.X
	}
	return v.Y
}

// HoldSplit runs locally on each side of method 72. The roster identifies
// the candidate prefix only. Y reserves inactive references for movers.
// At X a differing queue, a stale route or a pending comparison fails
// admission before anything can be published.
func (q *WordQueues) HoldSplit(op Op, v PreparePair, g uint64, receiving bool, roster []Registration) error {
	if g == 0 || !(Request{72, op, v.X.Base, g, v}).Valid() ||
		len(roster) > portal.MaxRecord/48 || uint64(len(roster)) > uint64(v.Wake)+uint64(v.Move) {
		return ErrInvalid
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	if old := q.pairs[op]; old != nil {
		if old.remote == nil || old.remote.receiving != receiving || old.request != v || old.xGen != g || !slices.Equal(old.remote.roster, roster) {
			return control.ErrDenied
		}
		return nil
	}
	key, generation := v.X, g
	if receiving {
		key, generation = v.Y, v.YGen
	}
	k := q.keys[key]
	if k == nil || k.generation != generation {
		return control.ErrDenied
	}
	if k.busy() || len(q.pairs) >= q.capacity {
		return control.ErrAgain
	}
	n := len(roster)
	woken := min(n, int(v.Wake))
	if receiving {
		if len(q.waits)+n-woken > q.capacity {
			return control.ErrAgain
		}
	} else if min(len(k.items), int(v.Wake)+int(v.Move)) != n {
		return control.ErrDenied
	}
	seen := make(map[Ref]bool, n)
	operations := make(map[Op]bool, n)
	p := &pair{request: v, xGen: g, list: make([]Waiter, n), woken: uint32(woken), compared: v.Flags == 0,
		remote: &splitPair{receiving: receiving, roster: slices.Clone(roster)}}
	for i, r := range roster {
		if !r.Wait.ID.Valid() || r.Generation == 0 || !r.Operation.Valid() || r.Operation == op ||
			r.Key != v.X || r.Version != g || seen[r.Wait] || operations[r.Operation] {
			return control.ErrDenied
		}
		if receiving {
			_, used := q.operations[r.Operation]
			if used || q.wakes[r.Operation] != nil || q.waits[r.Wait] != nil {
				return control.ErrDenied
			}
		} else if k.items[i].Registration != r || k.items[i].state != Waiting || k.items[i].current != v.X {
			return control.ErrDenied
		}
		seen[r.Wait] = true
		operations[r.Operation] = true
		p.list[i] = r.Waiter
	}
	if receiving {
		for _, r := range roster[woken:] {
			q.waits[r.Wait] = &registration{Registration: r, current: v.Y, observed: r.Expected}
			q.operations[r.Operation] = r.Wait
		}
	}
	k.frozen = op
	q.pairs[op] = p
	return nil
}

// DecideSplit is the 73 effect. Before X sends the decision it removes the
// chosen prefix and retains an immutable receipt. There is no second live
// queue while the decision is in flight. X stays fenced until ConfirmSplit.
// Y only sees an authenticated decision from X's current owner and accepts
// exactly the references reserved by 72.
func (q *WordQueues) DecideSplit(op Op, d DecidePair, list []Waiter) error {
	if !op.Valid() || !d.Choice.valid() || d.YGen == 0 ||
		len(list) > portal.MaxRecord/48 || uint64(len(list)) != uint64(d.Woken)+uint64(d.Moved) {
		return ErrInvalid
	}
	if err := validateWaitList(d, list); err != nil {
		return err
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	p := q.pairs[op]
	if p == nil || p.remote == nil || d.YGen != p.request.YGen {
		return control.ErrDenied
	}
	if p.closed {
		if !sameDecision(p.decision, d) || !slices.Equal(list, p.list) {
			return control.ErrDenied
		}
		return nil
	}
	out := !p.remote.receiving
	key := p.request.Y
	if out {
		key = p.request.X
	}
	k := q.keys[key]
	if k == nil || k.frozen != op {
		return control.ErrDenied
	}
	commit := d.Choice.Decision == control.Commit
	if commit {
		if d.Woken != p.woken || !slices.Equal(list, p.list) || out && (!p.compared || p.observed != p.request.Compare) {
			return control.ErrDenied
		}
	} else if len(list) != 0 {
		return control.ErrDenied
	}
	if out && commit {
		for i, r := range k.items[:len(list)] {
			if i < int(d.Woken) {
				r.state = Woken
				r.releasing = op
			} else {
				r.forwarded = true
				r.current = p.request.Y
			}
		}
		clear(k.items[:len(list)])
		k.items = k.items[len(list):]
	} else if !out {
		for _, item := range p.remote.roster[p.woken:] {
			r := q.waits[item.Wait]
			if commit {
				r.state = Waiting
				k.items = append(k.items, r)
			} else {
				delete(q.waits, item.Wait)
				delete(q.operations, item.Operation)
			}
		}
	}
	p.closed = true
	p.decision = d
	if !commit {
		p.list = nil
	}
	if !out {
		k.frozen = Op{}
		q.drain(k)
	}
	return nil
}

// ConfirmSplit is invoked by X after the authenticated target receipt has
// been checked against this decision. Losing a reply cannot thaw the key.
func (q *WordQueues) ConfirmSplit(op Op, d DecidePair) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	p := q.pairs[op]
	if p == nil || p.remote == nil || p.remote.receiving || !p.closed || !sameDecision(p.decision, d) {
		return control.ErrDenied
	}
	if p.remote.confirmed {
		return nil
	}
	k := q.keys[p.request.X]
	if k == nil || k.frozen != op {
		return control.ErrDenied
	}
	p.remote.confirmed = true
	for _, w := range p.list[:d.Woken] {
		q.waits[w.Wait].releasing = Op{}
	}
	k.frozen = Op{}
	q.drain(k)
	return nil
}

func sameDecision(a, b DecidePair) bool {
	// A new transport token can reference the same immutable sealed bytes.
	a.List.Token = Token{}
	b.List.Token = Token{}
	return a == b
}

// moving is called only for the pre-authorized movers in a PairDelivery.
// Epoch, identity, original comparison, deadline and queue generation must
// still match the event owner's retained registration.
func (q *WordQueues) moving(op Op, r Registration, requireReceipt bool) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	p, x := q.pairs[op], q.waits[r.Wait]
	if p == nil || p.remote == nil || p.remote.receiving || x == nil || x.Registration != r ||
		p.closed && p.decision.Choice.Decision != control.Commit {
		return control.ErrDenied
	}
	if requireReceipt && (!p.remote.confirmed || !x.forwarded || x.current != p.request.Y) {
		return control.ErrAgain
	}
	return nil
}

func (q *WordQueues) settleReceived(op Op, r Registration, want Outcome) (Outcome, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	p, x := q.pairs[op], q.waits[r.Wait]
	if p == nil {
		return Pending, control.ErrAgain
	}
	if p.remote == nil || !p.remote.receiving || p.closed && p.decision.Choice.Decision != control.Commit ||
		x == nil || x.Registration != r || x.current != p.request.Y || x.forwarded {
		return Pending, control.ErrDenied
	}
	out, _, err := q.settle(r.Waiter, want)
	if err == nil && out <= Waiting {
		return Pending, control.ErrAgain
	}
	return out, err
}
