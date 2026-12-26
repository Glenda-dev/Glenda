package nginx

import (
	"context"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"sync"
)

// The authority stays on B. At a checked user continuation the kernel has
// already drained the old B2 queue. Close the old business path, including
// any stale Portal binding, before dispatching on the new carrier.
type carrier struct {
	mu        sync.Mutex
	running   uint64
	plan      m.Plan
	machine   *m.Machine
	committed bool
}

func (r *carrier) enter(sender uint64) bool {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.plan.ID.Valid() && (!r.committed || sender != r.plan.To.Node) {
		return false
	}
	r.running++
	return true
}
func (r *carrier) leave() { r.mu.Lock(); r.running--; r.mu.Unlock() }

// Changing the volume may consume the old writer even when the reply
// is lost. Cache the outcome, including uncertainty, before allowing any
// duplicate prepare or commit to continue.
type mountReceipt struct {
	mu     sync.Mutex
	plan   m.Plan
	result error
}

func (x *Movement) mountOnce(ctx context.Context, plan m.Plan, prepare bool) error {
	r := &x.mount
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.plan.ID.Valid() {
		if r.plan != plan {
			return control.ErrDenied
		}
		return r.result
	}
	if !prepare {
		return control.ErrDenied
	}
	r.plan = plan
	r.result = x.handOff(ctx)
	return r.result
}

func (x *Movement) PrepareMove(ctx context.Context, plan m.Plan) error {
	a := &x.s.authority
	tid := plan.Thread.Sub
	cfg := x.s.cfg
	if tid < 2 || tid > 5 || !plan.Thread.ID.Valid() || !plan.ID.Valid() || !plan.Operation.Valid() ||
		plan.Operation.Epoch != plan.From.Boot || !plan.From.Valid() || !plan.To.Valid() ||
		plan.From != (m.Peer{Node: 1, Boot: cfg.Peer(1)}) || plan.To != (m.Peer{Node: 2, Boot: cfg.Peer(2)}) || !cfg.Admit() {
		return control.ErrDenied
	}
	if tid == 5 {
		if e := x.mountOnce(ctx, plan, true); e != nil || cfg.Local == 1 {
			return e
		}
	}
	if cfg.Local != 2 {
		return control.ErrDenied
	}
	r := &a.routes[tid]
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.plan.ID.Valid() {
		if r.plan == plan {
			return nil
		}
		return control.ErrDenied
	}
	if r.running != 0 {
		return control.ErrAgain
	}
	reg := &a.waits
	reg.mu.Lock()
	defer reg.mu.Unlock()
	p := reg.ports[tid]
	if p != nil {
		if p.route.At != plan.From || p.route.Run != 1 {
			return control.ErrDenied
		}
		if p.ticket != nil {
			root := ref(7, p.op.Serial)
			check := func(peer m.Peer, q m.Request) bool {
				return peer == plan.To && q.Op == plan.Operation && q.Object == root && a.cfg.Admit()
			}
			machine, e := m.NewMachine(m.Options{Family: m.WaitFamily, Self: plan.To, Coordinator: plan.To, Owner: plan.From, Root: root, Generation: p.route.Generation, Participants: []m.Peer{plan.From, plan.To}, Hooks: m.Hooks{Authorize: check, Admit: check, Proof: func(peer m.Peer, q m.Request) bool {
				if !check(peer, q) {
					return false
				}
				if v, ok := q.Body.(m.RouteWait); ok {
					return r.plan == plan && v.ThreadOp == plan.ID && v.Choice.Decision == control.Commit
				}
				return q.Method == 70
			}, Hold: p.ticket.Hold, Route: p.ticket.Route}})
			if e != nil {
				return e
			}
			_, e = machine.Apply(plan.To, m.Request{Method: 70, Op: plan.Operation, Object: root, Expected: p.route.Generation, Body: m.HoldWait{Thread: p.route.Thread, Operation: p.op, From: plan.From, To: plan.To, RunGen: 1}}, nil)
			if e != nil {
				return e
			}
			r.machine = machine
			if p.claim != 0 {
				a.cfg.Log("GLENDA:WEB claim hold tid=%d serial=%d batch=%d take=%d", tid, p.op.Serial, p.claim, p.take.Serial)
			}
			a.cfg.Log("GLENDA:WEB held tid=%d serial=%d method=70 generation=%d", tid, p.op.Serial, p.route.Generation)
		}
	}
	r.plan = plan
	return nil
}

// CommitMove is invoked by Move only after a successful independent QUERY
// of the source decision and local verification of the stopped context.
func (x *Movement) CommitMove(ctx context.Context, plan m.Plan) error {
	if x.s.cfg.Local == 1 && plan.Thread.Sub == 5 {
		return x.mountOnce(ctx, plan, false)
	}
	a := &x.s.authority
	tid := plan.Thread.Sub
	if tid < 2 || tid > 5 || !plan.ID.Valid() {
		return control.ErrDenied
	}
	r := &a.routes[tid]
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.plan != plan || r.running != 0 || !a.cfg.Admit() {
		return control.ErrDenied
	}
	if r.committed {
		return nil
	}
	reg := &a.waits
	reg.mu.Lock()
	defer reg.mu.Unlock()
	if p := reg.ports[tid]; p != nil {
		if p.ticket != nil {
			if r.machine == nil {
				return control.ErrDenied
			}
			state, e := r.machine.Apply(plan.To, m.Request{Method: 71, Op: plan.Operation, Object: ref(7, p.op.Serial), Expected: p.route.Generation, Body: m.RouteWait{Choice: m.Choice{Decision: control.Commit}, ThreadOp: plan.ID, RunGen: 2}}, nil)
			if e != nil {
				return e
			}
			if state.Phase != control.Active || state.Peer != plan.To {
				return control.ErrDenied
			}
			a.cfg.Log("GLENDA:WEB routed tid=%d serial=%d method=71 generation=%d", tid, p.op.Serial, state.Generation)
		}
		p.route.At = plan.To
		p.route.Generation++
		p.route.Run = 2
	}
	if tid == a.cfg.Worker {
		// Reattach low-numbered local control channels to B's own descriptors.
		a.mu.Lock()
		x.s.localMu.Lock()
		for _, d := range a.fds {
			for key, w := range d.watches {
				fd := key.fd
				if fd < FirstFD {
					x.s.local[int32(fd)] = w.mask
				}
			}
		}
		x.s.localMu.Unlock()
		a.mu.Unlock()
	}
	r.committed = true
	return nil
}

func (a *authority) localWorker() bool {
	r := &a.routes[a.cfg.Worker]
	r.mu.Lock()
	defer r.mu.Unlock()
	return a.cfg.Local == 2 && r.committed && r.plan.To.Node == 2
}
