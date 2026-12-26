package wait

import (
	"bytes"
	"crypto/sha256"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"sync"
)

// Region names the true backing, including the normalized offset. Bytes
// must already be confined to that range by the Memory service.
type Region struct {
	Object             Ref
	Offset, Generation uint64
	Bytes              []byte
}

func (r Region) valid() bool {
	return r.Object.ID.Valid() && r.Generation != 0 && fits(r.Offset, uint64(len(r.Bytes)))
}
func (r Region) overlap(s Region) bool {
	return r.Object == s.Object && overlaps(r.Offset, uint64(len(r.Bytes)), s.Offset, uint64(len(s.Bytes)))
}

type Route struct {
	Thread          Ref
	At              Peer
	Run, Generation uint64
}
type Grant struct {
	Route      Route
	Area, Data Region
	Clock      Ref
	// Check is the trusted adapter's final validation of this exact method,
	// actor, private Port, pinned ranges, generations, clock and FD/word rights.
	Check func(Command) error
	// Drain must verify writes visible and all independent writers stopped.
	Drain func() error
}
type Session struct {
	Ref        Ref
	Generation uint64
}

func (s Session) valid() bool { return s.Ref.ID.Valid() && s.Generation != 0 }

type Port struct {
	mu                 sync.Mutex
	id                 Ref
	capacity, occupied int
	history            map[Op]*Ticket
	pins               map[Op]*Ticket
	queue              []*Ticket
	session            Session
	next               uint64
	claims             map[Op]*batch
	current            *batch
}
type batch struct {
	owner          Session
	limit          int
	id             uint64
	items          []*Ticket
	acked, revoked bool
}
type Ticket struct {
	mu          sync.Mutex
	p           *Port
	c           Command
	grant       Grant
	fingerprint [32]byte
	start       uint64
	event       m.Event
	done        bool
	// The fields below are protected by the Port lock.
	route                               Route
	held                                Op
	target                              Peer
	saved, delivering, delivered, acked bool
	work                                any
}

func NewPort(id Ref, session Session, capacity int) (*Port, error) {
	if !id.ID.Valid() || !session.valid() || capacity < 1 {
		return nil, Invalid
	}
	return &Port{id: id, capacity: capacity, session: session, history: make(map[Op]*Ticket), pins: make(map[Op]*Ticket), claims: make(map[Op]*batch)}, nil
}
func (p *Port) Submit(protocol Protocol, method uint16, b2 []byte, g Grant, now uint64) (*Ticket, bool, error) {
	if !g.Route.Thread.ID.Valid() || !g.Route.At.Valid() || g.Route.Run == 0 || g.Route.Generation == 0 || !g.Area.valid() || g.Drain == nil || g.Check == nil {
		return nil, false, Denied
	}
	c, e := Decode(protocol, method, b2, g.Area.Bytes)
	if e != nil {
		return nil, false, e
	}
	if c.TimeMode == 2 && !g.Clock.ID.Valid() || c.TimeMode != 2 && g.Clock != (Ref{}) {
		return nil, false, Unsupported
	}
	if c.Options&Dedicated != 0 {
		if !g.Data.valid() || uint64(len(g.Data.Bytes)) != c.Count || g.Area.overlap(g.Data) {
			return nil, false, Denied
		}
	} else if len(g.Data.Bytes) > 0 {
		return nil, false, Denied
	}
	if e = g.Check(c); e != nil {
		return nil, false, e
	}
	h := sha256.New()
	h.Write(b2)
	h.Write(g.Area.Bytes[:64])
	h.Write(c.Input)
	h.Write(c.Payload)
	var hash [32]byte
	h.Sum(hash[:0])
	p.mu.Lock()
	defer p.mu.Unlock()
	if t := p.history[c.Operation]; t != nil {
		a := t.grant
		same := func(x, y Region) bool {
			return x.Object == y.Object && x.Generation == y.Generation && x.Offset == y.Offset
		}
		if t.fingerprint != hash || c.Method != t.c.Method || c.Protocol != t.c.Protocol || g.Route.Thread != a.Route.Thread || g.Clock != a.Clock || !same(g.Area, a.Area) || !same(g.Data, a.Data) {
			return nil, false, Conflict
		}
		return t, false, nil
	}
	if p.occupied >= p.capacity {
		return nil, false, Full
	}
	// A saved result may outlive batch acknowledgement. Never hand its
	// writable range to another operation while dispatch can still touch it.
	for _, other := range p.pins {
		a := other.grant
		if g.Area.overlap(a.Area) || g.Area.overlap(a.Data) || g.Data.overlap(a.Area) || g.Data.overlap(a.Data) && (c.Method == 1 || other.c.Method == 1) {
			return nil, false, Conflict
		}
	}
	if c.Options&Dedicated != 0 && c.Method == 2 {
		c.Payload = bytes.Clone(g.Data.Bytes)
	}
	t := &Ticket{p: p, c: c, grant: g, route: g.Route, fingerprint: hash, start: now}
	p.pins[c.Operation] = t
	p.history[c.Operation] = t
	p.occupied++
	return t, true, nil
}

// settle is invoked once under the ticket lock. Errors after side effects
// preserve an isolated record and never republish the operation.
func (t *Ticket) settle(r Result, outcome int32) {
	if t.done {
		return
	}
	ev := m.Event{Operation: t.c.Operation, Kind: 2, Outcome: outcome}
	if outcome == 0 {
		if r.write(t.c, t.grant.Area.Bytes, t.grant.Data.Bytes) != nil {
			ev.Outcome = -20
		} else {
			ev.Value = 1
		}
	}
	if t.grant.Drain() != nil {
		ev.Outcome = -21
		ev.Value = 0
	}
	if ev.Outcome == -20 || ev.Outcome == -21 {
		ev.Flags |= 2
	}
	t.p.mu.Lock()
	t.done = true
	t.event = ev
	t.p.queue = append(t.p.queue, t)
	t.p.mu.Unlock()
}
func (t *Ticket) Query() (m.Event, bool) {
	t.p.mu.Lock()
	defer t.p.mu.Unlock()
	return t.event, t.done
}
func (t *Ticket) expired(now uint64) bool {
	switch t.c.TimeMode {
	case 1:
		return now >= t.start && now-t.start >= t.c.Time
	case 2:
		return now >= t.c.Time
	}
	return false
}

// Take is the nonblocking primitive. A dispatcher can end its own finite
// wait without canceling business. Successful take retries retain the batch.
func (p *Port) Take(session Session, op Op, limit int) (uint64, []m.Event, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if session != p.session || !op.Valid() || limit < 1 {
		return 0, nil, Denied
	}
	b := p.claims[op]
	if b != nil {
		if b.owner != session || b.revoked || b.limit != limit {
			return 0, nil, Conflict
		}
	} else {
		if p.current != nil {
			return 0, nil, Conflict
		}
		if len(p.queue) == 0 {
			return 0, nil, control.ErrAgain
		}
		if p.next == ^uint64(0) {
			return 0, nil, Exhausted
		}
		n := min(limit, len(p.queue))
		p.next++
		b = &batch{owner: session, limit: limit, id: p.next, items: append([]*Ticket(nil), p.queue[:n]...)}
		p.claims[op] = b
		p.current = b
		clear(p.queue[:n])
		p.queue = p.queue[n:]
	}
	ev := make([]m.Event, len(b.items))
	for i, t := range b.items {
		ev[i] = t.event
	}
	return b.id, ev, nil
}
func (p *Port) Save(session Session, id uint64, index int) (m.Claim, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	b := p.current
	if session != p.session || b == nil || b.id != id || index < 0 || index >= len(b.items) {
		return m.Claim{}, Stale
	}
	t := b.items[index]
	t.saved = true
	stage := uint32(1)
	if t.delivered {
		stage = 2
	}
	return m.Claim{Operation: t.c.Operation, Port: p.id, Session: session.Ref, SessionGen: session.Generation, Claim: id, Ordinal: uint32(index), Stage: stage, Event: t.event}, nil
}
func (p *Port) Ack(session Session, take Op, id uint64) error {
	p.mu.Lock()
	defer p.mu.Unlock()
	b := p.claims[take]
	if session != p.session || b == nil || b.id != id || b.revoked || b.owner != session {
		return Stale
	}
	if b.acked {
		return nil
	}
	if p.current != b {
		return Stale
	}
	for _, t := range b.items {
		if !t.saved {
			return Conflict
		}
	}
	for _, t := range b.items {
		t.acked = true
		t.retirePin()
	}
	b.acked = true
	p.occupied -= len(b.items)
	p.current = nil
	return nil
}

// Replace is called only after the old claim path has been drained.
func (p *Port) Replace(old, next Session, drained bool) error {
	p.mu.Lock()
	defer p.mu.Unlock()
	if !drained || old != p.session || !next.valid() || next.Generation <= old.Generation {
		return Denied
	}
	if b := p.current; b != nil {
		b.revoked = true
		for _, t := range b.items {
			t.event.Flags |= 1
		}
		p.queue = append(append([]*Ticket(nil), b.items...), p.queue...)
		p.current = nil
	}
	p.session = next
	return nil
}

// Dispatch excludes Hold while the trusted dispatcher revalidates and
// copies the result. A failed partial copy must retain its proven prefix.
func (t *Ticket) Dispatch(r Route, fn func(m.Event) error) error {
	p := t.p
	p.mu.Lock()
	if !t.saved || t.held.Valid() || t.route != r || fn == nil {
		p.mu.Unlock()
		return Denied
	}
	if t.delivered {
		p.mu.Unlock()
		return nil
	}
	if t.delivering {
		p.mu.Unlock()
		return control.ErrAgain
	}
	t.delivering = true
	ev := t.event
	p.mu.Unlock()
	e := fn(ev)
	p.mu.Lock()
	t.delivering = false
	t.delivered = e == nil
	t.retirePin()
	p.mu.Unlock()
	return e
}

// Hold and Route are hooks for a migration.Machine authorized for this
// specific dispatch relation. Machine checks coordinator evidence for 71.
func (t *Ticket) Hold(op Op, h m.HoldWait) error {
	t.p.mu.Lock()
	defer t.p.mu.Unlock()
	if !op.Valid() || h.Operation != t.c.Operation || h.Thread != t.route.Thread || h.From != t.route.At || h.RunGen != t.route.Run || !h.To.Valid() || h.To.Node == h.From.Node || t.held.Valid() && (t.held != op || t.target != h.To) {
		return Denied
	}
	if t.delivering {
		return control.ErrAgain
	}
	t.held = op
	t.target = h.To
	return nil
}
func (t *Ticket) Route(op Op, v m.RouteWait) error {
	t.p.mu.Lock()
	defer t.p.mu.Unlock()
	if !op.Valid() || op != t.held || !v.ThreadOp.Valid() || v.Choice.Reserved != 0 {
		return Denied
	}
	to := t.target
	switch v.Choice.Decision {
	case control.Commit:
		if !to.Valid() || to.Node == t.route.At.Node || v.RunGen != t.route.Run+1 || v.RunGen == 0 || t.route.Generation == ^uint64(0) {
			return Denied
		}
		t.route.At = to
		t.route.Run = v.RunGen
		t.route.Generation++
	case control.Abort:
		if v.RunGen != t.route.Run {
			return Denied
		}
	default:
		return Invalid
	}
	t.held = Op{}
	t.target = Peer{}
	return nil
}

// retirePin ends this adapter's write exclusion only. The memory owner
// independently tracks the grant until all callers and devices drain.
func (t *Ticket) retirePin() {
	if t.acked && t.delivered && t.event.Flags&2 == 0 {
		delete(t.p.pins, t.c.Operation)
	}
}
