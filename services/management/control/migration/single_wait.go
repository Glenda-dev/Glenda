package migration

import (
	"sync"

	"glenda/services/management/control"
)

// SingleWait binds a one-item word queue to an authenticated transfer.
// Deadline is an immutable budget in the caller's clock domain. The caller
// must freeze its timer, account for elapsed time and retire the source
// before activating the destination. No host addresses or clocks move here.
type SingleWait struct {
	Transfer     Op
	From, To     Peer
	Registration Registration
}

// SingleCut is the per-transfer receipt. Keep it with the admitted operation
// across retries. Queue operations never acquire the receipt lock.
type SingleCut struct {
	mu       sync.Mutex
	queue    *WordQueues
	record   SingleWait
	imported bool
}

func (s SingleWait) valid() bool {
	r := s.Registration
	return s.Transfer.Valid() && s.Transfer != r.Operation && s.From.Valid() && s.To.Valid() && s.From.Node != s.To.Node &&
		r.Key.Valid() && r.Wait.ID.Valid() && r.Operation.Valid() && r.Generation != 0 && r.Version != 0 && r.Version != ^uint64(0)
}

// SealSingle excludes later source settlements, comparisons and wakes. It
// refuses a key with any additional history that the receipt cannot carry.
func (c *SingleCut) SealSingle(q *WordQueues, grant SingleWait) (SingleWait, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if q == nil || !grant.valid() {
		return SingleWait{}, ErrInvalid
	}
	if c.queue != nil {
		if c.queue != q || c.imported || c.record != grant {
			return SingleWait{}, control.ErrDenied
		}
		return c.record, nil
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	r := grant.Registration
	k, x := q.keys[r.Key], q.waits[r.Wait]
	if k == nil || k.generation != r.Version || x == nil || x.Registration != r || x.current != r.Key || x.forwarded {
		return SingleWait{}, control.ErrDenied
	}
	if k.busy() || len(k.items) != 1 || k.items[0] != x || len(k.pending) != 0 || x.state != Waiting || x.observed != r.Expected || x.queued || x.releasing.Valid() {
		return SingleWait{}, control.ErrAgain
	}
	for _, other := range q.waits {
		if other != x && (other.Key == r.Key || other.current == r.Key) {
			return SingleWait{}, control.ErrDenied
		}
	}
	for _, w := range q.wakes {
		if w.key == r.Key {
			return SingleWait{}, control.ErrDenied
		}
	}
	for _, p := range q.pairs {
		if p.request.X == r.Key || p.request.Y == r.Key {
			return SingleWait{}, control.ErrDenied
		}
	}
	// Leave a tombstone so Register cannot recreate the old source key.
	k.generation, k.frozen, k.items = 0, grant.Transfer, nil
	x.forwarded = true
	c.queue, c.record = q, grant
	return c.record, nil
}

// ImportSingle consumes only the exact sealed record authorized by the
// receiver. Preserve comparison success and waiter identity without reading
// the word again, even if its value has since changed.
func (c *SingleCut) ImportSingle(q *WordQueues, grant, record SingleWait) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if q == nil || !grant.valid() || grant != record {
		return control.ErrDenied
	}
	if c.queue != nil {
		if c.queue != q || !c.imported || c.record != grant {
			return control.ErrDenied
		}
		return nil
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	r := record.Registration
	if _, exists := q.operations[r.Operation]; exists || q.keys[r.Key] != nil || q.waits[r.Wait] != nil || q.wakes[r.Operation] != nil {
		return control.ErrDenied
	}
	if len(q.keys) >= q.capacity || len(q.waits) >= q.capacity {
		return control.ErrAgain
	}
	r.Version++
	x := &registration{Registration: r, current: r.Key, state: Waiting, observed: r.Expected}
	q.keys[r.Key] = &queue{generation: r.Version, items: []*registration{x}}
	q.waits[r.Wait], q.operations[r.Operation] = x, r.Wait
	c.queue, c.record, c.imported = q, record, true
	return nil
}
