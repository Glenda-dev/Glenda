package migration

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"slices"
	"sync/atomic"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// PairGrant comes from the two queue authorities and the original event
// owner. Both sides must already know the delivery references and deadlines.
// A command, its Op, or an arbitrary list supplied by the network cannot
// create a grant. Missing grants keep the affected operation closed.
type PairGrant struct {
	Source, Destination Peer
	Operation           Op
	XGeneration         uint64
	Plan                PreparePair
	Roster              []Registration
	Mode                uint16
}

type PairSession struct {
	grant        PairGrant
	self         Peer
	queue        *WordQueues
	network      Network
	machine      *Machine
	contents     moveBlock
	digest       [32]byte
	admit        func() bool
	sending      atomic.Bool
	prepared     bool
	withdrawing  bool
	sealRejected bool
}

func NewPairSession(g PairGrant, self Peer, q *WordQueues, n Network, admit func() bool) (*PairSession, error) {
	if !g.Source.Valid() || !g.Destination.Valid() || g.Source.Node == g.Destination.Node ||
		g.Operation.Epoch != g.Source.Boot || self != g.Source && self != g.Destination || q == nil || n == nil || admit == nil ||
		g.Mode < 1 || g.Mode > 3 || len(g.Roster) > portal.MaxRecord/48 || uint64(len(g.Roster)) > uint64(g.Plan.Wake)+uint64(g.Plan.Move) ||
		!(Request{72, g.Operation, g.Plan.X.Base, g.XGeneration, g.Plan}).Valid() {
		return nil, ErrInvalid
	}
	g.Roster = slices.Clone(g.Roster)
	s := &PairSession{grant: g, self: self, queue: q, network: n, admit: admit}
	h := sha256.New()
	for _, r := range g.Roster {
		if r.Key != g.Plan.X || r.Version != g.XGeneration || r.Generation == 0 || !r.Operation.Valid() || !r.Wait.ID.Valid() {
			return nil, ErrInvalid
		}
		if err := binary.Write(h, le, r.Waiter); err != nil {
			return nil, err
		}
	}
	h.Sum(s.digest[:0])
	m, err := NewMachine(Options{Family: WaitFamily, Root: g.Plan.X.Base, Self: self, Owner: g.Source,
		Coordinator: g.Source, Generation: g.XGeneration, Capacity: 1, Hooks: Hooks{
			Authorize: func(p Peer, r Request) bool {
				if r.Op != g.Operation || r.Expected != g.XGeneration || r.Object != g.Plan.X.Base {
					return false
				}
				if r.Method == 7 {
					return p == g.Source || p == g.Destination
				}
				if p != g.Source {
					return false
				}
				if r.Method == 8 {
					return true
				}
				if v, ok := r.Body.(PreparePair); ok {
					return r.Method == 72 && v == g.Plan
				}
				_, ok := r.Body.(DecidePair)
				return ok && r.Method == 73
			},
			Admit: func(Peer, Request) bool { return admit() },
			Proof: func(p Peer, r Request) bool { return p == g.Source && r.Op == g.Operation },
			HoldPair: func(op Op, v PreparePair) error {
				return q.HoldSplit(op, v, g.XGeneration, self == g.Destination, g.Roster)
			},
			ApplyPair: q.DecideSplit,
			Withdraw: func(op Op) error {
				d := DecidePair{Choice: Choice{Decision: control.Abort}, YGen: g.Plan.YGen}
				if err := q.DecideSplit(op, d, nil); err != nil || self == g.Destination {
					return err
				}
				return q.ConfirmSplit(op, d)
			},
		}})
	if err != nil {
		return nil, err
	}
	s.machine = m
	return s, nil
}

func (s *PairSession) remote() Peer {
	remote := s.grant.Destination
	if s.self == remote {
		remote = s.grant.Source
	}
	return remote
}
func (s *PairSession) link() *portal.Association {
	remote := s.remote()
	a := s.network.Association(remote.Node)
	if a == nil || Peer(a.Peer()) != remote || Peer(a.Self()) != s.self || a.RecoveryOnly() {
		return nil
	}
	select {
	case <-a.Done():
		return nil
	default:
		return a
	}
}
func (s *PairSession) transfer() portal.Transfer {
	return portal.Transfer{Purpose: 4, Mode: s.grant.Mode, Context: portal.ID(s.grant.Plan.X.Base.ID), Bytes: uint64(len(s.grant.Roster)) * 48}
}
func (s *PairSession) Inspect() (State, error) { return s.machine.Inspect(s.grant.Operation) }

// PairLookup resolves only pre-existing, authenticated grants. Implementations
// must be safe for concurrent admission, CONTROL and BULK delivery.
type PairLookup func(Peer, Op) *PairSession

func (lookup PairLookup) Configure(base portal.Config) portal.Config {
	cfg := base
	find := func(peer portal.Peer, f portal.Frame) *PairSession {
		if !f.Internal || f.SID != 0 || (f.Kind != portal.Bulk && f.Kind != portal.Control) {
			return nil
		}
		s := lookup(Peer(peer), Op(f.Op))
		if s == nil || s.grant.Operation != Op(f.Op) || s.remote() != Peer(peer) {
			return nil
		}
		return s
	}
	cfg.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if s := find(p, f); s != nil {
			if l == portal.BusinessLane && f.Kind == portal.Bulk {
				if f.Method == portal.Status || f.Method == portal.Release {
					return portal.Progress
				}
				return portal.New
			}
			if l == portal.ControlLane && f.Kind == portal.Control {
				switch f.Method {
				case 72:
					return portal.New
				case 7, 8, 73:
					return portal.Progress
				}
			}
			return portal.Deny
		}
		if base.Classify == nil {
			return portal.Deny
		}
		return base.Classify(p, l, f)
	}
	cfg.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		s := find(p, f)
		if s == nil {
			return base.Authorize != nil && base.Authorize(p, f, t)
		}
		if s.self != s.grant.Destination || t != s.transfer() || s.link() == nil || !s.admit() {
			return false
		}
		st, err := s.Inspect()
		return err == nil && (st.Phase == control.Prepared || st.Phase == control.Settled)
	}
	cfg.SealDigest = func(p portal.Peer, f portal.Frame, t portal.Transfer) [32]byte {
		if s := find(p, f); s != nil {
			return s.digest
		}
		if base.SealDigest != nil {
			return base.SealDigest(p, f, t)
		}
		return [32]byte{}
	}
	cfg.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		s := find(p, f)
		if s == nil {
			if base.Command != nil {
				return base.Command(ctx, p, l, f)
			}
			return nil, -5
		}
		if l != portal.ControlLane || s.self != s.grant.Destination {
			return nil, -5
		}
		b, err := s.receive(f)
		switch err {
		case nil:
			return b, 0
		case control.ErrAgain:
			return nil, -11
		case ErrInvalid:
			return nil, -7
		default:
			return nil, -5
		}
	}
	return cfg
}

func (s *PairSession) receive(f portal.Frame) ([]byte, error) {
	a := s.link()
	if a == nil {
		return nil, control.ErrAgain
	}
	if f.Method == 7 || f.Method == 8 {
		q, err := control.ParseRequest(f.Method, s.grant.Operation, f.Body)
		if err != nil {
			return nil, err
		}
		return s.machine.Handle(s.grant.Source, q)
	}
	q, err := ParseCommand(f)
	if err != nil {
		return nil, err
	}
	if q.Op != s.grant.Operation || q.Object != s.grant.Plan.X.Base || q.Expected != s.grant.XGeneration {
		return nil, control.ErrDenied
	}
	var block Block
	switch v := q.Body.(type) {
	case PreparePair:
		if v != s.grant.Plan {
			return nil, control.ErrDenied
		}
	case DecidePair:
		block = v.List
		if block.Bytes != 0 && block.Bytes != s.transfer().Bytes {
			return nil, control.ErrDenied
		}
	default:
		return nil, control.ErrDenied
	}
	st, err := s.contents.apply(a, s.machine, s.grant.Source, f, q, block, s.transfer(), false)
	if err != nil {
		return nil, err
	}
	return st.Bytes(), nil
}

// PairDriver implements the optional wait service's 72/73 driver. Each
// invocation belongs to one ticket. Retries may replace its context or its
// transport, but never the command identity, queue plan or list contents.
type PairDriver struct {
	ctx context.Context
	s   *PairSession
}

func (s *PairSession) Driver(ctx context.Context) *PairDriver { return &PairDriver{ctx: ctx, s: s} }
func (d *PairDriver) SourceQueues() *WordQueues               { return d.s.queue }

func (d *PairDriver) invokeRemote(a *portal.Association, q Request) (State, error) {
	f, err := q.Command(portal.Unlimited)
	if err != nil {
		return State{}, err
	}
	return d.call(a, f)
}

func (d *PairDriver) call(a *portal.Association, f portal.Frame) (State, error) {
	response, err := a.Command(d.ctx, f)
	if err != nil {
		return State{}, err
	}
	if response.Status != 0 {
		return State{}, portal.RemoteError(response.Status)
	}
	st, err := control.ParseStateFor(WaitFamily, response.Body)
	if err != nil {
		return State{}, err
	}
	if st.Peer != d.s.grant.Source || st.Generation != d.s.grant.XGeneration {
		return State{}, control.ErrDenied
	}
	return st, nil
}

func (d *PairDriver) request(method uint32) control.Request {
	g := d.s.grant
	return control.Request{Method: method, Op: g.Operation, Object: g.Plan.X.Base, Expected: g.XGeneration, Family: WaitFamily}
}

func (d *PairDriver) status(a *portal.Association, method uint32) (State, error) {
	q := d.request(method)
	body, err := q.MarshalBinary()
	if err != nil {
		return State{}, err
	}
	return d.call(a, portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(q.Op), Method: method, Body: body, Remaining: portal.Unlimited})
}

// Query inspects the target receipt. Only the replayed 73 with the same
// list can confirm a split. A 40-byte State alone does not identify a list.
func (d *PairDriver) Query() (State, error) {
	if d.s.self != d.s.grant.Source {
		return State{}, control.ErrDenied
	}
	a := d.s.link()
	if a == nil {
		return State{}, control.ErrAgain
	}
	return d.status(a, 7)
}

// If the second authority definitively refused preparation, withdraw only
// the first reservation. A lost response to 8 retries that same withdrawal.
func (d *PairDriver) withdrawFirst(a *portal.Association) error {
	s := d.s
	s.withdrawing = true
	if FirstKey(s.grant.Plan) == s.grant.Plan.X {
		if _, err := s.machine.Handle(s.grant.Source, d.request(8)); err != nil {
			return err
		}
	} else {
		st, err := d.status(a, 8)
		if err != nil {
			return err
		}
		if st.Phase != control.Aborted {
			return control.ErrAgain
		}
	}
	return control.ErrDenied
}

func (d *PairDriver) Seal(op Op, b []byte) (Block, error) {
	s := d.s
	if !s.sending.CompareAndSwap(false, true) {
		return Block{}, control.ErrAgain
	}
	defer s.sending.Store(false)
	if op != s.grant.Operation || s.self != s.grant.Source || !s.prepared || len(b) == 0 || uint64(len(b)) != s.transfer().Bytes || sha256.Sum256(b) != s.digest {
		return Block{}, control.ErrDenied
	}
	a := s.link()
	if a == nil {
		return Block{}, control.ErrAgain
	}
	if !s.sealRejected {
		block, err := d.copy(a, b)
		if err != portal.RemoteError(-5) {
			return block, err
		}
		if st, e := s.Inspect(); e != nil || st.Phase != control.Prepared {
			return Block{}, control.ErrAgain
		}
		// This is an explicit refusal before any local decision. Keep
		// retrying the same abort if its acknowledgement is lost.
		s.sealRejected = true
	}
	g := s.grant
	abort := DecidePair{Choice: Choice{Decision: control.Abort}, YGen: g.Plan.YGen}
	q := Request{73, g.Operation, g.Plan.X.Base, g.XGeneration, abort}
	if err := d.decide(a, q, abort, nil); err != nil {
		return Block{}, err
	}
	return Block{}, control.ErrDenied
}

func (d *PairDriver) copy(a *portal.Association, b []byte) (Block, error) {
	s := d.s
	if s.contents.sender != nil && !s.contents.sent.Matches(b) {
		return Block{}, control.ErrDenied
	}
	if s.contents.sender != a {
		parent := portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(s.grant.Operation), Method: 73, Remaining: portal.Unlimited}
		copyBlock := a.Copy
		if s.grant.Mode != 1 {
			copyBlock = a.Direct
		}
		t, err := copyBlock(d.ctx, parent, s.transfer(), b)
		if err != nil {
			return Block{}, err
		}
		s.contents.sent = Block{Token(t), uint64(len(b)), sha256.Sum256(b)}
		s.contents.sender = a
	}
	return s.contents.sent, nil
}

func (d *PairDriver) Invoke(q Request, b []byte) error {
	s := d.s
	if !s.sending.CompareAndSwap(false, true) {
		return control.ErrAgain
	}
	defer s.sending.Store(false)
	g := s.grant
	if s.self != g.Source || q.Op != g.Operation || q.Expected != g.XGeneration || q.Object != g.Plan.X.Base || !q.Valid() {
		return control.ErrDenied
	}
	a := s.link()
	if a == nil {
		return control.ErrAgain
	}
	switch v := q.Body.(type) {
	case PreparePair:
		if v != g.Plan || len(b) != 0 {
			return control.ErrDenied
		}
		if s.withdrawing {
			return d.withdrawFirst(a)
		}
		// A preparation error keeps any acquired key closed. Only retry
		// this exact attempt. A missing answer is not evidence of an abort.
		local := func() error {
			st, err := s.machine.Apply(g.Source, q, nil)
			if err == nil && st.Phase == control.Aborted {
				return control.ErrDenied
			}
			return err
		}
		remote := func() error {
			state, err := d.invokeRemote(a, q)
			if err != nil {
				return err
			}
			if state.Phase != control.Prepared && state.Phase != control.Settled {
				return control.ErrDenied
			}
			return nil
		}
		first, second := local, remote
		if FirstKey(v) == v.Y {
			first, second = remote, local
		}
		if err := first(); err != nil {
			return err
		}
		if err := second(); err != nil {
			if !s.prepared && (err == control.ErrDenied || err == portal.RemoteError(-5)) {
				return d.withdrawFirst(a)
			}
			return err
		}
		s.prepared = true
		return nil
	case DecidePair:
		if !s.prepared {
			return control.ErrDenied
		}
		if len(b) != 0 {
			if !v.List.Matches(b) || s.contents.sender == nil || !s.contents.sent.Matches(b) {
				return control.ErrDenied
			}
			block, err := d.copy(a, b)
			if err != nil {
				return err
			}
			v.List = block
			q.Body = v
		} else if v.List != (Block{}) {
			return ErrInvalid
		}
		return d.decide(a, q, v, b)
	}
	return control.ErrDenied
}
func (d *PairDriver) decide(a *portal.Association, q Request, v DecidePair, b []byte) error {
	s := d.s
	local, err := s.machine.Apply(s.grant.Source, q, b)
	if err != nil {
		return err
	}
	remote, err := d.invokeRemote(a, q)
	if err != nil {
		return err
	}
	if local != remote || remote.Progress != uint64(v.Woken)+uint64(v.Moved) {
		return control.ErrDenied
	}
	return s.queue.ConfirmSplit(q.Op, v)
}
