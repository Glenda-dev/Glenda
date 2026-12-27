package wait

import (
	"context"
	"encoding/binary"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
)

// Mapping is supplied by the local memory adapter after resolving CoW and
// range permissions. Mapping is unique to a logical space and alias.
// OwnerGeneration changes with queue authority, not physical page migration.
type Mapping struct {
	Mapping, Backing                                       Ref
	Start, Length, BackingOffset, Version, OwnerGeneration uint64
	Coherent, Authorized                                   bool
	Load32                                                 func(offset, version uint64) (uint32, error)
}

func (a Mapping) Key(addr uint64, private bool) (m.Key, error) {
	if !a.Authorized || !a.Coherent || !a.Mapping.ID.Valid() || a.Version == 0 || a.OwnerGeneration == 0 {
		return m.Key{}, Denied
	}
	if addr%4 != 0 || a.Start > addr || !fits(a.Start, a.Length) || a.Length < 4 || addr-a.Start > a.Length-4 {
		return m.Key{}, Invalid
	}
	k := m.Key{Scope: 1, Base: a.Mapping, Position: addr - a.Start}
	if !private {
		if !fits(a.BackingOffset, a.Length) {
			return m.Key{}, Invalid
		}
		k.Scope = 2
		k.Base = a.Backing
		k.Position += a.BackingOffset
	}
	if !k.Valid() {
		return m.Key{}, Invalid
	}
	return k, nil
}

type wordWork struct {
	q           *m.WordQueues
	r           m.Registration
	other       m.Key
	targetGen   uint64
	intent      m.Outcome
	transferred m.Key
}

// WordStep can return ErrAgain while an earlier comparison or requeue has
// the key. Retry on the same ticket. The caller's Load32 adapter must verify
// the version atomically at the authorized mapping holder.
func (t *Ticket) WordStep(q *m.WordQueues, wait Ref, generation uint64, a Mapping, now uint64, want m.Outcome) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.done {
		return nil
	}
	c := t.c
	if c.Protocol != Word || c.Method == 3 || q == nil || want != m.Pending && (want < m.Cancelled || want > m.Exited) {
		return Invalid
	}
	x, ok := t.work.(*wordWork)
	if !ok {
		if t.work != nil {
			return Conflict
		}
		key, e := a.Key(c.Address, c.Options&Private != 0)
		if e != nil {
			return e
		}
		if e = q.Register(key, a.OwnerGeneration); e != nil {
			return e
		}
		x = &wordWork{q: q, r: m.Registration{Waiter: m.Waiter{Wait: wait, Operation: c.Operation, Generation: generation}, Key: key, Version: a.OwnerGeneration, Expected: c.Argument, Deadline: c.Time}}
		if c.Method == 1 {
			if a.Load32 == nil {
				return Denied
			}
			if _, e = q.Begin(x.r); e != nil {
				return e
			}
			value, e := a.Load32(c.Address-a.Start, a.Version)
			if e != nil {
				if err := q.FailComparison(x.r); err != nil {
					return err
				}
				t.settle(Result{}, -14)
				return nil
			}
			if _, e = q.Complete(x.r, value); e != nil {
				return e
			}
		}
		t.work = x
	}
	if q != x.q || x.r.Wait != wait || x.r.Generation != generation {
		return Conflict
	}
	if c.Method == 2 {
		n, e := q.Wake(c.Operation, x.r.Key, x.r.Version, c.Argument)
		if e != nil {
			return e
		}
		t.settle(Result{Value: int64(n)}, 0)
		return nil
	}
	if want == m.Pending && t.expired(now) {
		want = m.Expired
	}
	if x.intent == m.Pending {
		x.intent = want
	}
	state, _, e := q.Settle(x.r.Waiter, x.intent)
	if e != nil {
		return e
	}
	return t.finishWord(state)
}

// TransferredWordStep continues the original event ticket. No Port or
// ticket lock is held during a remote call. A held route still prevents
// application dispatch even if the result arrives during the transfer.
func (t *Ticket) TransferredWordStep(ctx context.Context, d *m.PairDelivery, now uint64, want m.Outcome) error {
	t.mu.Lock()
	if t.done {
		t.mu.Unlock()
		return nil
	}
	x, ok := t.work.(*wordWork)
	if d == nil || !ok || t.c.Method != 1 || want != m.Pending && (want < m.Cancelled || want > m.Exited) {
		t.mu.Unlock()
		return Invalid
	}
	if want == m.Pending && t.expired(now) {
		want = m.Expired
	}
	if x.intent == m.Pending {
		x.intent = want
	}
	intent := x.intent
	t.mu.Unlock()
	state, key, err := d.Settle(ctx, x.q, x.r, intent)
	if err != nil {
		return err
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.done {
		return nil
	}
	x.transferred = key
	return t.finishWord(state)
}

type remoteWake struct {
	delivery *m.PairDelivery
	key      m.Key
	owner    uint64
}

// RemoteWake executes a previously authorized shared Word.wake on the
// destination of a committed requeue. The bound object and relative position
// are fixed before calling out, so retries cannot address another mapping.
func (t *Ticket) RemoteWake(ctx context.Context, d *m.PairDelivery, a Mapping) error {
	t.mu.Lock()
	c := t.c
	if d == nil || c.Protocol != Word || c.Method != 2 || c.Options != 0 {
		t.mu.Unlock()
		return Invalid
	}
	key, err := a.Key(c.Address, false)
	if err != nil {
		t.mu.Unlock()
		return err
	}
	w := remoteWake{d, key, a.OwnerGeneration}
	if t.work == nil {
		t.work = w
	}
	if current, ok := t.work.(remoteWake); !ok || current != w {
		t.mu.Unlock()
		return Conflict
	}
	done := t.done
	t.mu.Unlock()
	if done {
		return nil
	}
	n, err := d.Wake(ctx, key, w.owner, c.Operation, c.Argument)
	if err != nil {
		return err
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if !t.done {
		t.settle(Result{Value: int64(n)}, 0)
	}
	return nil
}

func (t *Ticket) finishWord(state m.Outcome) error {
	switch state {
	case m.Pending, m.Waiting:
		return control.ErrAgain
	case m.Woken:
		t.settle(Result{}, 0)
	case m.Mismatch:
		t.settle(failure(11), 0)
	case m.Expired:
		t.settle(failure(110), 0)
	case m.Revoked:
		t.settle(Result{}, -14)
	case m.Cancelled, m.Exited:
		t.settle(Result{}, -13)
	}
	return nil
}

// PairDriver routes methods 72 and 73 to the source decision owner. A
// failed call can have committed. Invoke must replay the same command by
// its control identity. Seal produces a durable reference at the target.
type PairDriver interface {
	Invoke(m.Request, []byte) error
	Seal(Op, []byte) (m.Block, error)
}
type pairWork struct {
	request            m.Request
	decision           m.DecidePair
	data               []byte
	selected, mismatch bool
	q                  *m.WordQueues
	mapping            Mapping
}

func (t *Ticket) Requeue(q *m.WordQueues, controlOp Op, x, y Mapping, d PairDriver) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.done {
		return nil
	}
	c := t.c
	if c.Protocol != Word || c.Method != 3 || d == nil || q == nil || controlOp == c.Operation || !controlOp.Valid() {
		return Invalid
	}
	p, ok := t.work.(*pairWork)
	if !ok {
		a, e := x.Key(c.Address, c.Options&Private != 0)
		if e != nil {
			return e
		}
		b, e := y.Key(c.Address2, c.Options&Private != 0)
		if e != nil {
			return e
		}
		if a == b || c.Options&Compare != 0 && x.Load32 == nil {
			return Invalid
		}
		if e = q.Register(a, x.OwnerGeneration); e != nil {
			return e
		}
		if split, ok := d.(interface{ SourceQueues() *m.WordQueues }); ok {
			if split.SourceQueues() != q {
				return Denied
			}
		} else if e = q.Register(b, y.OwnerGeneration); e != nil {
			return e
		}
		v := m.PreparePair{X: a, Y: b, YGen: y.OwnerGeneration, Wake: c.Argument, Move: c.Move, Compare: c.Expected, Flags: (c.Options & Compare) >> 1}
		p = &pairWork{q: q, mapping: x, request: m.Request{Op: controlOp, Method: 72, Object: a.Base, Expected: x.OwnerGeneration, Body: v}}
		t.work = p
	}
	if p.q != q || p.request.Op != controlOp {
		return Conflict
	}
	if !p.selected {
		if e := d.Invoke(p.request, nil); e != nil {
			return e
		}
		v := p.request.Body.(m.PreparePair)
		var observed uint32
		var err error
		if v.Flags != 0 {
			observed, err = p.mapping.Load32(c.Address-p.mapping.Start, p.mapping.Version)
		}
		p.decision = m.DecidePair{Choice: m.Choice{Decision: control.Abort}, YGen: v.YGen}
		if err == nil {
			list, woken, match, e := q.Select(controlOp, observed)
			if e != nil {
				return e
			}
			p.mismatch = !match
			if match {
				p.decision.Choice.Decision = control.Commit
				p.decision.Woken = woken
				p.decision.Moved = uint32(len(list)) - woken
				p.data, e = binary.Append(nil, le, list)
				if e != nil {
					return e
				}
			}
		}
		p.selected = true
	}
	if len(p.data) > 0 && !p.decision.List.Valid() {
		block, e := d.Seal(controlOp, bytesCopy(p.data))
		if e != nil {
			return e
		}
		if !block.Matches(p.data) {
			return Invalid
		}
		p.decision.List = block
	}
	req := p.request
	req.Method = 73
	req.Body = p.decision
	if e := d.Invoke(req, bytesCopy(p.data)); e != nil {
		return e
	}
	if p.mismatch {
		t.settle(failure(11), 0)
	} else if p.decision.Choice.Decision == control.Abort {
		t.settle(Result{}, -14)
	} else {
		t.settle(Result{Value: int64(p.decision.Woken) + int64(p.decision.Moved)}, 0)
	}
	return nil
}
func bytesCopy(b []byte) []byte { return append([]byte(nil), b...) }
