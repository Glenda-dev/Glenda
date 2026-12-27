package migration

import (
	"crypto/sha256"
	"slices"
	"sync"
	"sync/atomic"

	"glenda/services/management/control"
)

// StopWitness is local evidence from the executing kernel. Never put this
// value in a GMG1 context or forward it as permission on another machine.
type StopWitness struct{ StopID, ExecGen, Seq uint64 }

func (w StopWitness) Valid() bool { return w.StopID != 0 && w.ExecGen != 0 && w.Seq != 0 }

// Hooks are the trusted local owner's IPC boundary. Every mutating hook
// must reconcile interrupted attempts by original Op before issuing work.
// ErrInvalid and ErrDenied promise rejection before effects. Ambiguous
// errors pin the exact request until reconciliation.
// The hooks must not block dispatch waiting for a reverse control message.
type Hooks struct {
	Authorize func(Peer, Request) bool
	Admit     func(Peer, Request) bool
	// Proof checks external service records at the commit point. In particular
	// it must consult the coordinator for follower decisions and may never
	// infer a missing decision from timeout or a larger generation.
	Proof   func(Peer, Request) bool
	Reserve func(Op, PrepareThread) error
	Stop    func(Op) (Thread, StopWitness, error)
	Install func(Op, Thread) (StopWitness, error)
	Resume  func(Op, uint64) error
	// InspectStart checks an uncertain first release; nil or unknown blocks.
	InspectStart func(Op, uint64) (started, known bool)
	Retire       func(Op, uint64) error
	Ready        func(Op, uint64, StopWitness) bool
	Prepare      func(Op, Mapping) error
	Fence        func(Op, SealMap) error
	Publish      func(Op, PublishMap) error
	Hold         func(Op, HoldWait) error
	Route        func(Op, RouteWait) error
	HoldPair     func(Op, PreparePair) error
	ApplyPair    func(Op, DecidePair, []Waiter) error
	Withdraw     func(Op) error
}
type Options struct {
	Family                   uint32
	Self, Coordinator, Owner Peer
	Root                     Ref
	Generation               uint64
	Participants             []Peer
	Target                   Target
	Hooks                    Hooks
	Capacity                 int
}
type receipt struct {
	peer         Peer
	method, step uint32
}
type activity struct {
	state    State
	expected uint64
	accepted map[receipt]Digest
	thread   PrepareThread
	witness  StopWitness
	snapshot []byte
	digest   Digest
	reports  uint32
	choice   uint32
	starting bool
	stopping bool
	pending  Digest
	mapping  Mapping
	replica  bool
	mapSeq   uint64
	proofs   map[Peer]uint32
	fenced   bool
	drained  bool
	wait     HoldWait
	pair     PreparePair
}
type Machine struct {
	mu         sync.Mutex
	transfer   atomic.Pointer[machineTransfer]
	cfg        Options
	current    Op
	entries    map[Op]*activity
	generation uint64
	owner      Peer
	closed     bool
	mapSeq     uint64
	published  Mapping
	fenced     bool
}

// Portal's BEGIN check has only a yes/no result. A simultaneous QUERY or
// witness inspection must not turn lock contention into an authorization
// failure. Publish only the current operation's transfer permission, not
// its mutable activity, witness or pending command. Writers hold m.mu.
type machineTransfer struct {
	op         Op
	recipient  Peer
	generation uint64
	phase      uint32
}

func (m *Machine) acceptsImage(op Op) bool {
	p := m.transfer.Load()
	return m.cfg.Family == ThreadFamily && p != nil && p.op == op && p.phase == control.Prepared
}

// Keep 73 retryable after a committed decision, including a lost reply.
// A withdrawal or abort closes the list even if 72 is replayed later.
func (m *Machine) acceptsPairList(op Op) bool {
	p := m.transfer.Load()
	return m.cfg.Family == WaitFamily && p != nil && p.op == op && (p.phase == control.Prepared || p.phase == control.Settled)
}

func (m *Machine) runningAt(op Op, peer Peer, generation uint64, phase uint32) bool {
	p := m.transfer.Load()
	return p != nil && p.op == op && p.recipient == peer && p.generation == generation && p.phase == phase
}

func NewMachine(cfg Options) (*Machine, error) {
	if cfg.Family < ThreadFamily || cfg.Family > WaitFamily || !cfg.Self.Valid() || !cfg.Owner.Valid() || !cfg.Coordinator.Valid() || !cfg.Root.ID.Valid() || cfg.Generation == 0 && cfg.Family != MapFamily || cfg.Hooks.Authorize == nil || cfg.Hooks.Admit == nil || cfg.Hooks.Proof == nil {
		return nil, ErrInvalid
	}
	if cfg.Capacity == 0 {
		cfg.Capacity = 1024
	}
	if cfg.Capacity < 1 {
		return nil, ErrInvalid
	}
	cfg.Participants = slices.Clone(cfg.Participants)
	for i, p := range cfg.Participants {
		if !p.Valid() || slices.Contains(cfg.Participants[:i], p) {
			return nil, ErrInvalid
		}
	}
	return &Machine{cfg: cfg, generation: cfg.Generation, owner: cfg.Owner, entries: make(map[Op]*activity)}, nil
}
func (m *Machine) Inspect(op Op) (State, error) {
	if !m.mu.TryLock() {
		return State{}, control.ErrAgain
	}
	defer m.mu.Unlock()
	if m.closed {
		return State{}, control.ErrDenied
	}
	x := m.entries[op]
	if x == nil {
		return State{}, control.ErrAgain
	}
	return x.state, nil
}
func (m *Machine) Close() {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.transfer.Store(nil)
	m.closed = true
}
func (m *Machine) participant(p Peer) bool { return slices.Contains(m.cfg.Participants, p) }
func (m *Machine) admissible(p Peer, q Request) bool {
	switch q.Method {
	case 50, 53, 60, 62, 63, 70, 71, 73:
		return p == m.cfg.Coordinator
	case 51, 52:
		return true // Matched against the authenticated plan below.
	case 61:
		return m.cfg.Self == m.cfg.Coordinator && m.participant(p)
	case 72:
		return m.cfg.Self == m.cfg.Coordinator || p == m.cfg.Coordinator
	}
	return false
}
func (m *Machine) start(q Request) (*activity, error) {
	switch q.Method {
	case 50, 60, 70, 72:
	default:
		return nil, control.ErrAgain
	}
	if q.Expected != m.generation {
		return nil, control.ErrDenied
	}
	if x := m.entries[m.current]; x != nil && x.state.Phase != control.Settled && x.state.Phase != control.Active && x.state.Phase != control.Aborted {
		return nil, control.ErrAgain
	}
	if len(m.entries) >= m.cfg.Capacity {
		return nil, control.ErrAgain
	}
	return &activity{state: State{Phase: control.Preparing, Generation: m.generation, Peer: m.owner}, expected: q.Expected, accepted: make(map[receipt]Digest)}, nil
}
func itemKey(p Peer, q Request) receipt {
	k := receipt{peer: p, method: q.Method}
	switch v := q.Body.(type) {
	case ReportMap:
		k.step = v.Step
	case ReportThread:
		k.step = v.Role
	}
	return k
}
func (m *Machine) Apply(peer Peer, q Request, data []byte) (State, error) {
	if !q.Valid() {
		return State{}, ErrInvalid
	}
	if !m.mu.TryLock() {
		return State{}, control.ErrAgain
	}
	defer m.mu.Unlock()
	c := m.cfg
	if m.closed || !peer.Valid() || c.Root != q.Object || c.Family != q.Family() || !m.admissible(peer, q) || !c.Hooks.Authorize(peer, q) {
		return State{}, control.ErrDenied
	}
	d, _ := q.ContentDigest()
	key := itemKey(peer, q)
	a := m.entries[q.Op]
	if a != nil {
		if old, ok := a.accepted[key]; ok {
			if old != d {
				return State{}, control.ErrDenied
			}
			return a.state, nil
		}
		if a.pending != (Digest{}) && a.pending != d {
			return State{}, control.ErrDenied
		}
		if q.Op != m.current || q.Expected != a.expected || a.choice != 0 || a.state.Phase == control.Aborted || a.state.Phase == control.Settled {
			return State{}, control.ErrDenied
		}
	}
	var decision uint32
	switch v := q.Body.(type) {
	case DecideThread:
		decision = v.Choice.Decision
	case PublishMap:
		decision = v.Choice.Decision
	case RouteWait:
		decision = v.Choice.Decision
	case DecidePair:
		decision = v.Choice.Decision
	}
	if decision == 0 || c.Self == c.Coordinator {
		if !c.Hooks.Admit(peer, q) {
			return State{}, control.ErrAgain
		}
	}
	if !c.Hooks.Proof(peer, q) {
		return State{}, control.ErrAgain
	}
	fresh := a == nil
	if fresh {
		var err error
		a, err = m.start(q)
		if err != nil {
			return State{}, err
		}
	}
	var err error
	switch q.Family() {
	case ThreadFamily:
		err = m.applyThread(a, peer, q, data)
	case MapFamily:
		err = m.applyMap(a, peer, q, data)
	case WaitFamily:
		err = m.applyWait(a, q, data)
	}
	if err != nil {
		if err == ErrInvalid || err == control.ErrDenied {
			a.pending = Digest{}
		}
		return State{}, err
	}
	if fresh {
		m.entries[q.Op] = a
		m.current = q.Op
	}
	a.pending = Digest{}
	a.accepted[key] = d
	a.choice = decision
	switch q.Body.(type) {
	case PrepareThread:
		// Staging remains authorized during the drain. Retransmissions of
		// this command return above and cannot reopen a closed permission.
		m.transfer.Store(&machineTransfer{op: q.Op, phase: control.Prepared})
	case DecideThread:
		m.transfer.Store(nil)
	case PreparePair, DecidePair:
		m.transfer.Store(&machineTransfer{op: q.Op, phase: a.state.Phase})
	}
	return a.state, nil
}
func (m *Machine) applyThread(a *activity, p Peer, q Request, data []byte) error {
	c := m.cfg
	switch v := q.Body.(type) {
	case PrepareThread:
		if v.From != m.owner || c.Self != v.From && c.Self != v.To && c.Self != c.Coordinator {
			return control.ErrDenied
		}
		if c.Hooks.Reserve == nil {
			return control.ErrAgain
		}
		if err := c.Hooks.Reserve(q.Op, v); err != nil {
			return err
		}
		a.thread = v
		a.state.Phase = control.Prepared
	case StageThread:
		if p != a.thread.From || c.Self != a.thread.To || v.MapSeq != a.thread.MapSeq || a.witness.Valid() {
			return control.ErrDenied
		}
		if c.Hooks.Install == nil {
			return control.ErrAgain
		}
		t, err := q.Thread(data, c.Target)
		if err != nil || t.Space != a.thread.Space || t.ImageGen != a.thread.ImageGen {
			return ErrInvalid
		}
		a.pending, _ = q.ContentDigest()
		a.state.Phase = control.Draining
		w, err := c.Hooks.Install(q.Op, t)
		if err != nil {
			return err
		}
		if !w.Valid() {
			return control.ErrAgain
		}
		a.witness = w
		a.digest = v.Context.Digest
		a.state.Phase = control.Draining
	case ReportThread:
		if c.Self != c.Coordinator || v.Role == 1 && p != a.thread.From || v.Role == 2 && p != a.thread.To || v.MapSeq != a.thread.MapSeq || v.Digest == (Digest{}) || a.digest != (Digest{}) && a.digest != v.Digest || p == c.Self && !a.witness.Valid() {
			return control.ErrDenied
		}
		a.digest = v.Digest
		a.reports |= v.Role
		a.state.Progress++
		a.state.Phase = control.Draining
	case DecideThread:
		if a.stopping {
			return control.ErrAgain
		}
		if a.digest != (Digest{}) && v.Digest != a.digest {
			return control.ErrDenied
		}
		if v.Choice.Decision == control.Commit {
			if c.Self == c.Coordinator && a.reports != 3 || (c.Self == a.thread.From || c.Self == a.thread.To) && !a.witness.Valid() {
				return control.ErrAgain
			}
			m.owner = a.thread.To
		}
		m.generation = v.NewGen
		a.state = State{Phase: control.Decided, Generation: m.generation, Peer: m.owner}
	default:
		return ErrInvalid
	}
	return nil
}

// Freeze returns only the source's user-visible GMG1 record, never the stop
// witness. Repeated calls return the same stopped cut through the decision.
func (m *Machine) Freeze(op Op) ([]byte, error) {
	if !m.mu.TryLock() {
		return nil, control.ErrAgain
	}
	defer m.mu.Unlock()
	c := m.cfg
	a := m.entries[op]
	if m.closed || a == nil || op != m.current || a.choice != 0 || a.thread.From != c.Self || a.state.Phase == control.Aborted || c.Hooks.Stop == nil {
		return nil, control.ErrDenied
	}
	if a.snapshot != nil {
		return slices.Clone(a.snapshot), nil
	}
	q := Request{50, op, c.Root, a.expected, a.thread}
	if !c.Hooks.Authorize(c.Coordinator, q) || !c.Hooks.Admit(c.Coordinator, q) || !c.Hooks.Proof(c.Coordinator, q) {
		return nil, control.ErrAgain
	}
	a.stopping = true
	a.state.Phase = control.Draining
	t, w, err := c.Hooks.Stop(op)
	if err != nil {
		return nil, err
	}
	if !w.Valid() || t.Space != a.thread.Space || t.ImageGen != a.thread.ImageGen || !c.Target.accept(t) {
		return nil, ErrInvalid
	}
	b, err := (Record{Kind: ThreadKind, Owner: c.Root, Generation: a.expected, Parts: 1, Cut: a.thread.MapSeq, Entries: []any{t}}).MarshalBinary()
	if err != nil {
		return nil, err
	}
	d := sha256.Sum256(b)
	if a.digest != (Digest{}) && a.digest != d {
		return nil, control.ErrDenied
	}
	a.stopping = false
	a.snapshot = b
	a.digest = d
	a.witness = w
	a.state.Phase = control.Draining
	return slices.Clone(b), nil
}

// Activate follows a recorded decision. A lost first-release reply invokes
// InspectStart, never a second blind 0522. Every dependency remains closed
// until the local owner can independently verify its evidence.
func (m *Machine) Activate(op Op) (State, error) {
	if !m.mu.TryLock() {
		return State{}, control.ErrAgain
	}
	defer m.mu.Unlock()
	a := m.entries[op]
	c := m.cfg
	if m.closed || a == nil || c.Family != ThreadFamily || a.choice == 0 || m.current != op {
		return State{}, control.ErrDenied
	}
	if a.state.Phase != control.Decided {
		return a.state, nil
	}
	if c.Hooks.Ready == nil || !c.Hooks.Ready(op, m.generation, a.witness) {
		return a.state, control.ErrAgain
	}
	if m.owner == c.Self {
		if a.witness.Valid() {
			if a.starting {
				if c.Hooks.InspectStart == nil {
					return a.state, control.ErrAgain
				}
				started, known := c.Hooks.InspectStart(op, m.generation)
				if !known {
					return a.state, control.ErrAgain
				}
				if started {
					a.snapshot = nil
					a.state.Phase = control.Active
					m.publishLocation(op, a)
					return a.state, nil
				}
				a.starting = false
			}
			if c.Hooks.Resume == nil {
				return a.state, control.ErrAgain
			}
			a.starting = true
			if err := c.Hooks.Resume(op, m.generation); err != nil {
				return a.state, err
			}
		} else if a.choice != control.Abort {
			return a.state, control.ErrDenied
		}
		a.state.Phase = control.Active
	} else {
		if c.Hooks.Retire == nil {
			return a.state, control.ErrAgain
		}
		if err := c.Hooks.Retire(op, a.expected); err != nil {
			return a.state, err
		}
		a.state.Phase = control.Settled
	}
	a.snapshot = nil
	m.publishLocation(op, a)
	return a.state, nil
}

func (m *Machine) publishLocation(op Op, a *activity) {
	m.transfer.Store(&machineTransfer{op: op, recipient: a.state.Peer, generation: a.state.Generation, phase: a.state.Phase})
}
