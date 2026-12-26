package asyncfile

import (
	"glenda/services/management/control"
	"glenda/services/management/control/migration"
	"glenda/services/network/portal"
	"sync"
	"sync/atomic"
)

type HandoffConfig struct {
	Disk    control.Disk
	Cluster [16]byte
	Admit   func() bool
	Faults  bool
}
type Handoff struct {
	e                                    *Endpoint
	cfg                                  HandoffConfig
	mu                                   sync.Mutex
	plan                                 migration.Plan
	root, memory                         control.Ref
	active                               *control.Owner
	route                                *migration.Machine
	staged                               []byte
	received                             portal.Token
	input                                *portal.Association
	final                                control.Request
	settled, prepared, committed, routed atomic.Bool
	lost                                 [80]atomic.Bool
}

func (e *Endpoint) NewHandoff(c HandoffConfig) (*Handoff, error) {
	if c.Disk == nil || c.Cluster == ([16]byte{}) || c.Admit == nil || e.cfg.Provider != 2 {
		return nil, control.ErrInvalid
	}
	return &Handoff{cfg: c, e: e}, nil
}

const handoffID = uint64(1) << 57

func (h *Handoff) op() control.Op {
	return control.Op{Epoch: h.plan.Operation.Epoch, Serial: handoffID}
}
func (h *Handoff) request(n uint32) control.Request {
	return control.Request{Method: n, Op: h.op(), Object: h.root, Expected: 1}
}
func (h *Handoff) begin() control.Request {
	q := h.request(20)
	q.Transfer = control.Transfer{From: h.plan.From, To: h.plan.To, NewGen: 2, Schema: portSchema}
	return q
}
func (h *Handoff) routeRequest(n uint32) migration.Request {
	q := migration.Request{Method: n, Op: control.Op{Epoch: h.op().Epoch, Serial: handoffID + 1}, Object: control.Ref{ID: h.root.ID, Sub: 3}, Expected: 1}
	if n == 70 {
		q.Body = migration.HoldWait{Thread: h.plan.Thread, Operation: control.Op(h.e.operation(2)), From: h.plan.From, To: h.plan.To, RunGen: 1}
	} else {
		q.Body = migration.RouteWait{Choice: migration.Choice{Decision: control.Commit}, ThreadOp: control.ID{Issuer: h.plan.Operation.Epoch, Serial: h.plan.Operation.Serial}, RunGen: 2}
	}
	return q
}
func (h *Handoff) transfer(n uint64) portal.Transfer {
	return portal.Transfer{Purpose: 4, Mode: 1, Bytes: n, Context: portal.ID(h.root.ID)}
}
func (h *Handoff) live(a *portal.Association) bool {
	if a == nil || a.RecoveryOnly() {
		return false
	}
	first, last := control.Peer(a.Self()), control.Peer(a.Peer())
	if h.e.cfg.Local == 2 {
		first, last = last, first
	}
	return h.plan.From == first && h.plan.To == last
}
func (h *Handoff) initialize(plan migration.Plan) error {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.active != nil || !plan.Thread.ID.Valid() || !plan.Operation.Valid() || !plan.ID.Valid() {
		return control.ErrDenied
	}
	h.plan = plan
	a := h.e.link()
	if !h.live(a) {
		return control.ErrAgain
	}
	root := h.e.binding(a, event).Object
	h.root = control.Ref{ID: control.ID(root.ID)}
	h.memory = control.Ref{ID: control.ID(h.e.binding(a, memory).Object.ID)}
	b, err := h.cfg.Disk.Load()
	if err != nil {
		return err
	}
	l := control.Local{Cluster: h.cfg.Cluster, Disk: h.cfg.Disk, Self: control.Peer(a.Self()), Fresh: len(b) == 0,
		Authorize: func(p control.Peer, q control.Request) bool {
			return q.Op == h.op() && q.Expected == 1 && q.Object == h.root && (p == plan.From || p == plan.To)
		},
		Admit: func(p control.Peer, q control.Request) bool { return h.cfg.Admit() && h.live(h.e.link()) }}
	h.active, err = control.OpenOwner(l, h.root, plan.From, 1, h)
	if err != nil {
		return err
	}
	hooks := migration.Hooks{
		Authorize: func(p control.Peer, q migration.Request) bool { return p == plan.From && q == h.routeRequest(q.Method) },
		Admit:     func(control.Peer, migration.Request) bool { return h.cfg.Admit() },
		Proof: func(_ control.Peer, q migration.Request) bool {
			return q.Method == 70 || q.Method == 71 && h.settled.Load() && h.committed.Load()
		},
		Hold:  func(control.Op, migration.HoldWait) error { return nil },
		Route: func(control.Op, migration.RouteWait) error { h.routed.Store(true); return nil },
	}
	h.route, err = migration.NewMachine(migration.Options{Family: migration.WaitFamily, Self: l.Self, Coordinator: plan.From, Owner: plan.From, Root: h.routeRequest(70).Object, Generation: 1, Hooks: hooks})
	if err == nil {
		h.prepared.Store(true)
	}
	return err
}
func (h *Handoff) Prepare(q control.Request) bool {
	t := q.Transfer
	return q.Method == 20 && t.Schema == portSchema && t.From == h.plan.From && t.To == h.plan.To && t.NewGen == 2 && len(t.External) == 0
}
func (h *Handoff) Block(p control.Peer, q control.Request) ([]byte, error) {
	if p != h.plan.From || q.Index != 0 || q.Bytes > 4096 {
		return nil, control.ErrDenied
	}
	a := h.e.link()
	if !h.live(a) {
		return nil, control.ErrAgain
	}
	t := portal.Token(q.Data)
	if h.input == a && t == h.received && h.staged != nil {
		return h.staged, nil
	}
	b, err := a.Take(t, portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(q.Op)}, h.transfer(q.Bytes))
	if err != nil {
		return nil, control.ErrDenied
	}
	data := append([]byte(nil), b...)
	if err = a.Finish(t); err != nil {
		return nil, control.ErrDenied
	}
	if len(h.staged) != 0 && string(data) != string(h.staged) {
		return nil, control.ErrDenied
	}
	h.staged = data
	h.received = t
	h.input = a
	return data, nil
}
func (h *Handoff) Validate(t control.Transfer, blocks [][]byte) bool {
	if t.Schema != portSchema || len(blocks) != 1 {
		return false
	}
	_, ok := h.decode(blocks[0])
	return ok
}
func (h *Handoff) Quiesce(r control.Ref, g uint64) error {
	if r != h.root || g != 1 || h.e.cfg.Local != 1 {
		return control.ErrDenied
	}
	if len(h.staged) == 0 {
		b, err := h.capture()
		if err != nil {
			return err
		}
		h.staged = b
	}
	return nil
}
func (h *Handoff) External(control.Request, control.Ref, uint32) bool { return false }
func (h *Handoff) Ready(q control.Request, b [][]byte) bool {
	if h.e.cfg.Local == 1 {
		return len(h.staged) > 0 && q.Decision == control.Commit
	}
	return q.Decision == control.Commit && h.Validate(q.Transfer, b)
}
