package migration

import (
	"cmp"
	"encoding/binary"
	"slices"
	"sync"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// WordQueues holds only the two-key ordering and result reservations. The
// actual read is performed by the authorized mapping holder outside the lock.
// An unresolved comparison blocks exactly one key and retains later wakes.
type WordQueues struct {
	mu         sync.Mutex
	capacity   int
	seq        uint64
	operations map[Op]Ref
	keys       map[Key]*queue
	waits      map[Ref]*registration
	wakes      map[Op]*wake
	pairs      map[Op]*pair
}
type Outcome uint8

const (
	Pending Outcome = iota
	Waiting
	Mismatch
	Woken
	Cancelled
	Expired
	Revoked
	Exited
)

type Registration struct {
	Waiter
	Key      Key
	Version  uint64
	Expected uint32
	Deadline uint64
}
type registration struct {
	Registration
	current   Key
	state     Outcome
	observed  uint32
	queued    bool
	forwarded bool
	releasing Op
}
type queue struct {
	generation uint64
	compare    *registration
	frozen     Op
	items      []*registration
	pending    []*wake
}
type wake struct {
	seq         uint64
	stop        *registration
	outcome     Outcome
	op          Op
	key         Key
	generation  uint64
	count, done uint32
	ready       bool
}
type pair struct {
	request  PreparePair
	xGen     uint64
	decision DecidePair
	list     []Waiter
	woken    uint32
	compared bool
	observed uint32
	closed   bool
	remote   *splitPair
}

func NewWordQueues(capacity int) *WordQueues {
	return &WordQueues{capacity: capacity, operations: make(map[Op]Ref), keys: make(map[Key]*queue), waits: make(map[Ref]*registration), wakes: make(map[Op]*wake), pairs: make(map[Op]*pair)}
}
func (q *WordQueues) Register(k Key, g uint64) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if !k.Valid() || g == 0 {
		return ErrInvalid
	}
	if x := q.keys[k]; x != nil {
		if g == x.generation {
			return nil
		}
		if g < x.generation {
			return control.ErrDenied
		}
		if x.busy() || len(x.items) != 0 {
			return control.ErrAgain
		}
	} else if len(q.keys) >= q.capacity {
		return control.ErrAgain
	}
	q.keys[k] = &queue{generation: g}
	return nil
}
func (k *queue) busy() bool { return k.compare != nil || k.frozen.Valid() }
func (q *WordQueues) Begin(r Registration) (Outcome, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if !r.Operation.Valid() || !r.Wait.ID.Valid() || r.Generation == 0 {
		return Pending, ErrInvalid
	}
	if old := q.waits[r.Wait]; old != nil {
		if old.Registration != r || old.forwarded {
			return Pending, control.ErrDenied
		}
		return old.state, nil
	}
	if _, ok := q.operations[r.Operation]; ok || q.wakes[r.Operation] != nil {
		return Pending, control.ErrDenied
	}
	k := q.keys[r.Key]
	if k == nil || k.generation != r.Version {
		return Pending, control.ErrDenied
	}
	if k.busy() || len(q.waits) >= q.capacity {
		return Pending, control.ErrAgain
	}
	x := &registration{Registration: r, current: r.Key}
	q.operations[r.Operation] = r.Wait
	q.waits[r.Wait] = x
	k.compare = x
	return Pending, nil
}
func (q *WordQueues) Complete(r Registration, value uint32) (Outcome, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	x := q.waits[r.Wait]
	if x == nil || x.Registration != r || x.forwarded {
		return Pending, control.ErrDenied
	}
	if x.state != Pending {
		if x.observed != value {
			return Pending, control.ErrDenied
		}
		return x.state, nil
	}
	k := q.keys[r.Key]
	if k.compare != x || k.generation != r.Version {
		return Pending, control.ErrDenied
	}
	x.observed = value
	x.state = Mismatch
	if value == r.Expected {
		x.state = Waiting
		k.items = append(k.items, x)
	}
	k.compare = nil
	q.drain(k)
	return x.state, nil
}
func (q *WordQueues) drain(k *queue) {
	if k.busy() {
		return
	}
	for _, w := range k.pending {
		if x := w.stop; x != nil {
			x.queued = false
			if x.state == Waiting && !x.forwarded {
				current := q.keys[x.current]
				if i := slices.Index(current.items, x); i >= 0 {
					current.items = slices.Delete(current.items, i, i+1)
					x.state = w.outcome
				}
			}
			continue
		}
		n := min(len(k.items), int(w.count))
		for _, x := range k.items[:n] {
			x.state = Woken
		}
		clear(k.items[:n])
		k.items = k.items[n:]
		w.done = uint32(n)
		w.ready = true
	}
	k.pending = nil
}
func (q *WordQueues) Wake(op Op, key Key, g uint64, count uint32) (uint32, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if !op.Valid() {
		return 0, ErrInvalid
	}
	w := q.wakes[op]
	if w == nil {
		if _, exists := q.operations[op]; exists {
			return 0, control.ErrDenied
		}
		k := q.keys[key]
		if k == nil || k.generation != g {
			return 0, control.ErrDenied
		}
		if len(q.wakes) >= q.capacity {
			return 0, control.ErrAgain
		}
		q.seq++
		w = &wake{seq: q.seq, op: op, key: key, generation: g, count: count}
		q.wakes[op] = w
		k.pending = append(k.pending, w)
		q.drain(k)
	} else if w.key != key || w.generation != g || w.count != count {
		return 0, control.ErrDenied
	}
	if !w.ready {
		return 0, control.ErrAgain
	}
	return w.done, nil
}

// Settle follows the stable waiter across requeue. A terminal outcome can
// never be changed. Query by passing Pending.
func (q *WordQueues) Settle(w Waiter, want Outcome) (Outcome, Key, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	return q.settle(w, want)
}

func (q *WordQueues) settle(w Waiter, want Outcome) (Outcome, Key, error) {
	if want != Pending && (want < Cancelled || want > Exited) {
		return Pending, Key{}, ErrInvalid
	}
	x := q.waits[w.Wait]
	if x == nil || x.Waiter != w {
		return Pending, Key{}, control.ErrDenied
	}
	if x.releasing.Valid() {
		return Pending, x.current, control.ErrAgain
	}
	if x.forwarded {
		// Callers retain the original settlement intent until the handoff
		// receipt allows them to resolve this waiter at its new key.
		return Pending, x.current, control.ErrAgain
	}
	if want != Pending && x.state <= Waiting {
		k := q.keys[x.current]
		if k.busy() {
			// Retain the original order at X as well as the event ticket's
			// intent at Y. After an abort (or for an unselected waiter)
			// this cancellation must still precede a later wake at X.
			if !x.queued {
				q.seq++
				k.pending = append(k.pending, &wake{seq: q.seq, stop: x, outcome: want})
				x.queued = true
			}
			return x.state, x.current, control.ErrAgain
		}
		i := slices.Index(k.items, x)
		if i < 0 {
			return Pending, Key{}, control.ErrDenied
		}
		k.items = slices.Delete(k.items, i, i+1)
		x.state = want
	}
	return x.state, x.current, nil
}
func compareKey(a, b Key) int {
	return cmp.Or(cmp.Compare(a.Scope, b.Scope), cmp.Compare(a.Base.ID.Issuer, b.Base.ID.Issuer), cmp.Compare(a.Base.ID.Serial, b.Base.ID.Serial), cmp.Compare(a.Base.Sub, b.Base.Sub), cmp.Compare(a.Position, b.Position))
}

// HoldPair pins both keys in unsigned logical order. No comparison or
// network call occurs while the queue mutex is held.
func (q *WordQueues) HoldPair(op Op, v PreparePair, xGen uint64) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if !op.Valid() || xGen == 0 || !(Request{72, op, v.X.Base, xGen, v}).Valid() {
		return ErrInvalid
	}
	x, y := q.keys[v.X], q.keys[v.Y]
	if x == nil || y == nil || xGen != x.generation || v.YGen != y.generation {
		return control.ErrDenied
	}
	if old := q.pairs[op]; old != nil {
		if old.remote != nil || old.request != v || old.xGen != xGen {
			return control.ErrDenied
		}
		return nil
	}
	if len(q.pairs) >= q.capacity || x.busy() || y.busy() {
		return control.ErrAgain
	}
	n := min(len(x.items), int(v.Wake)+int(v.Move))
	if n > portal.MaxRecord/48 {
		return control.ErrDenied
	}
	p := &pair{request: v, xGen: xGen, woken: min(uint32(n), v.Wake), compared: v.Flags == 0, list: make([]Waiter, n)}
	for i, r := range x.items[:n] {
		p.list[i] = r.Waiter
	}
	first, second := x, y
	if compareKey(v.X, v.Y) > 0 {
		first, second = y, x
	}
	first.frozen = op
	second.frozen = op
	q.pairs[op] = p
	return nil
}
func (q *WordQueues) Select(op Op, observed uint32) ([]Waiter, uint32, bool, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	p := q.pairs[op]
	if p == nil || p.remote != nil && p.remote.receiving || p.closed || p.compared && p.observed != observed {
		return nil, 0, false, control.ErrDenied
	}
	p.observed = observed
	p.compared = true
	if p.request.Flags == 1 && observed != p.request.Compare {
		return nil, 0, false, nil
	}
	return slices.Clone(p.list), p.woken, true, nil
}
func (q *WordQueues) ApplyPair(op Op, d DecidePair, list []Waiter) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	p := q.pairs[op]
	if p == nil || p.remote != nil || !d.Choice.valid() || p.request.YGen != d.YGen {
		return control.ErrDenied
	}
	if err := validateWaitList(d, list); err != nil {
		return err
	}
	if p.closed {
		if d != p.decision || !slices.Equal(list, p.list) {
			return control.ErrDenied
		}
		return nil
	}
	x, y := q.keys[p.request.X], q.keys[p.request.Y]
	if x.frozen != op || y.frozen != op {
		return control.ErrDenied
	}
	if d.Choice.Decision == control.Commit {
		if !p.compared || p.observed != p.request.Compare || d.Woken != p.woken || uint64(d.Moved)+uint64(d.Woken) != uint64(len(p.list)) || !slices.Equal(list, p.list) {
			return control.ErrDenied
		}
		for i, r := range x.items[:len(list)] {
			if i < int(d.Woken) {
				r.state = Woken
			} else {
				r.current = p.request.Y
				y.items = append(y.items, r)
			}
		}
		clear(x.items[:len(list)])
		x.items = x.items[len(list):]
	} else if len(list) != 0 || d.Woken != 0 || d.Moved != 0 {
		return ErrInvalid
	}
	p.closed = true
	p.decision = d
	if d.Choice.Decision == control.Abort {
		p.list = nil
	}
	x.frozen = Op{}
	y.frozen = Op{}
	// Merge by arrival sequence. A deferred cancellation follows its
	// waiter to Y and a deferred wake stays on its original key.
	pending := append(slices.Clone(x.pending), y.pending...)
	x.pending = nil
	y.pending = nil
	slices.SortFunc(pending, func(i, j *wake) int { return cmp.Compare(i.seq, j.seq) })
	for _, w := range pending {
		k := x
		if w.stop == nil {
			k = q.keys[w.key]
		}
		k.pending = append(k.pending, w)
		q.drain(k)
	}
	return nil
}

// FailComparison withdraws a prepared comparison whose authorized Load32
// could not run. It never fabricates a value or leaves later wakes blocked.
func (q *WordQueues) FailComparison(r Registration) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	x := q.waits[r.Wait]
	k := q.keys[r.Key]
	if x == nil || x.Registration != r || x.state != Pending || k == nil || k.compare != x {
		return control.ErrDenied
	}
	k.compare = nil
	x.state = Revoked
	q.drain(k)
	return nil
}

// Position obtains one queue-local snapshot while preparing a GMG1 wait.
// An unresolved pair decision or load prevents publishing a stale key.
func (q *WordQueues) Position(w Waiter) (Key, uint64, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	x := q.waits[w.Wait]
	if x == nil || x.Waiter != w {
		return Key{}, 0, control.ErrDenied
	}
	if x.forwarded {
		return x.current, 0, control.ErrAgain
	}
	k := q.keys[x.current]
	if k.busy() {
		return Key{}, 0, control.ErrAgain
	}
	if x.state != Waiting {
		return x.current, 0, nil
	}
	index := slices.Index(k.items, x)
	if index < 0 {
		return Key{}, 0, control.ErrDenied
	}
	return x.current, uint64(index) + 1, nil
}

func validateWaitList(d DecidePair, list []Waiter) error {
	if len(list) > portal.MaxRecord/48 {
		return ErrInvalid
	}
	if len(list) == 0 {
		if d.List != (Block{}) {
			return ErrInvalid
		}
	} else {
		data, err := binary.Append(nil, le, list)
		if err != nil || !d.List.Matches(data) {
			return ErrInvalid
		}
	}
	return nil
}
