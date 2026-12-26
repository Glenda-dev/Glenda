package remote

import (
	"context"
	"errors"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// Census implementations own their own durable barriers. CloseGate must
// stop new dependencies on the exact source boot, including prepared imports.
// Inventory includes all previous dependencies until completion is proved.
// Missing or unverified services return an error, never an empty inventory.
type Census interface {
	CloseGate(source control.Peer, gate uint64) error
	Inventory(source control.Peer, gate uint64) (version uint64, rows []control.Blocker, err error)
}

type withdrawal struct {
	mu                    sync.Mutex
	running               sync.Mutex
	closed                atomic.Bool
	services              map[string]Census
	gate                  *control.Gate
	received              [4]bool
	inspected             atomic.Bool
	queried, acknowledged bool
}

func (x *Exercise) Register(name string, s Census) error {
	e := &x.evac
	e.mu.Lock()
	defer e.mu.Unlock()
	if name == "" || name == "storage" || name == "owner" || s == nil || e.closed.Load() || e.services[name] != nil {
		return control.ErrDenied
	}
	if e.services == nil {
		e.services = map[string]Census{}
	}
	e.services[name] = s
	return nil
}

func isReview(f portal.Frame) bool { return f.Kind == portal.Control && f.Op.Serial == namespace+2 }

func (x *Exercise) barrier() control.Request {
	a := x.peers[1]
	return control.Request{Method: 40, Source: a, Object: control.Ref{ID: control.ID{Issuer: a.Boot, Serial: 2}}, Expected: a.Boot, Gate: a.Boot, Op: control.Op{Epoch: a.Boot, Serial: namespace + 2}}
}

func (x *Exercise) openBarrier() error {
	e := &x.evac
	q := x.barrier()
	if e.gate == nil {
		d := &stable{meter: &x.ep.meter, v: x.disk, start: 16 << 20, slot: 2 << 20}
		prior, err := d.Load()
		if err != nil {
			return err
		}
		var expected []control.Peer
		if x.self == 1 {
			expected = []control.Peer{x.peers[2], x.peers[3]}
		}
		l := control.Local{Cluster: x.node().View().Cluster, Self: x.peers[x.self], Disk: d, Fresh: len(prior) == 0,
			Authorize: func(p control.Peer, r control.Request) bool {
				if r.Op != q.Op || r.Expected != q.Expected {
					return false
				}
				if r.Method == 7 {
					return x.self == 1 && p == x.peers[2] && r.Family == control.Evacuation
				}
				if r.Method == 41 {
					return x.self == 1 && (p == x.peers[2] || p == x.peers[3])
				}
				return p == q.Source
			},
			Admit: func(control.Peer, control.Request) bool { return false }}
		e.gate, err = control.OpenGate(l, q.Object, q.Source, expected)
		if err != nil {
			return err
		}
	}
	e.closed.Store(true)
	if _, err := e.gate.Handle(q.Source, q); err != nil {
		return err
	}
	for _, s := range e.services {
		if err := s.CloseGate(q.Source, q.Gate); err != nil {
			return err
		}
	}
	return x.inventory()
}

// The built-in service proves that generation 7 has been relinquished and
// that B and C can operate without A. This is independent of other services.
func (x *Exercise) storageClear() bool {
	if x.self == 3 {
		ep := x.ep
		ep.mu.Lock()
		defer ep.mu.Unlock()
		current, err := ep.volume.Current()
		if err != nil || current.Writer != x.peers[2] || current.Generation != 42 || current.MountGen != 8 {
			return false
		}
		for k, s := range ep.sessions {
			if k.link.Peer().Node == 1 && (!s.closing || s.busy != 0) {
				return false
			}
		}
		return true
	}
	x.mu.Lock()
	defer x.mu.Unlock()
	raw, err := x.owner.Handle(x.peers[x.self], control.Request{Method: 7, Op: x.op, Object: x.mount, Expected: 7, Family: control.Ownership})
	if err != nil {
		return false
	}
	s, err := control.ParseState(raw)
	if err != nil || s.Peer != x.peers[2] || s.Generation != 8 {
		return false
	}
	if x.self == 1 {
		return s.Phase == control.Settled && !x.owner.Serving(7)
	}
	return s.Phase == control.Active && x.owner.Serving(8)
}
func (x *Exercise) inventory() error {
	q := x.barrier()
	e := &x.evac
	names := []string{"storage"}
	for name := range e.services {
		names = append(names, name)
	}
	slices.Sort(names)
	var rows []control.Blocker
	var versions []control.CensusVersion
	for _, name := range names {
		var version uint64
		var list []control.Blocker
		var err error
		if name == "storage" {
			version = 2
			if !x.storageClear() {
				version = 1
				list = []control.Blocker{{Object: x.mount, Owner: q.Source, Family: control.Ownership, Reason: control.Participants, Generation: 7}}
			}
		} else {
			version, list, err = e.services[name].Inventory(q.Source, q.Gate)
			if err != nil {
				return err
			}
		}
		versions = append(versions, control.CensusVersion{Name: name, Version: version, Digest: control.BlockerDigest(list)})
		rows = append(rows, list...)
	}
	return e.gate.Census(versions, rows)
}

func (x *Exercise) reviewCommand(p portal.Peer, f portal.Frame) ([]byte, int32) {
	if x.ensure() != nil {
		return nil, -11
	}
	q, err := control.ParseRequest(f.Method, control.Op(f.Op), f.Body)
	want := x.barrier()
	if err != nil || q.Op != want.Op || q.Object != want.Object || q.Expected != want.Expected {
		return nil, -7
	}
	e := &x.evac
	e.mu.Lock()
	defer e.mu.Unlock()
	switch q.Method {
	case 7:
		if x.self != 1 || e.gate == nil || control.Peer(p) != x.peers[2] || q.Family != control.Evacuation {
			return nil, -5
		}
	case 40:
		if control.Peer(p) != want.Source || q.Source != want.Source || q.Gate != want.Gate || x.self == 1 {
			return nil, -5
		}
		if err = x.openBarrier(); err != nil {
			return nil, -11
		}
		r, err := e.gate.Receipt()
		if err != nil {
			return nil, -11
		}
		// Do not block an inbound control worker on a reverse RPC.
		go func() {
			ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
			defer cancel()
			if _, err := x.rpc(ctx, 1, r); err != nil {
				x.ep.meter.services.Store(uint64(len(e.services) + 1))
				x.logf("GLENDA:REVIEW report: %v", err)
			}
		}()
	case 42:
		if control.Peer(p) != want.Source || e.gate == nil || x.inventory() != nil {
			return nil, -11
		}
	case 41:
		if e.gate == nil || x.self != 1 || p.Node < 2 || p.Node > 3 || control.Peer(p) != x.peers[p.Node] {
			return nil, -5
		}
	default:
		return nil, -5
	}
	result, err := e.gate.Handle(control.Peer(p), q)
	if err != nil {
		return nil, -5
	}
	switch q.Method {
	case 42:
		e.inspected.Store(true)
	case 7:
		if e.gate.CanShutdown() {
			e.queried = true
		}
	case 41:
		e.received[p.Node] = true
		// Gate.Handle has already checked the exact durable version and
		// digest. After shutdown it accepts only an identical report.
		if p.Node == 2 && e.queried && e.gate.CanShutdown() {
			e.acknowledged = true
		}
	}
	return result, 0
}

type reviewer struct {
	x     *Exercise
	ctx   context.Context
	local control.Request
}

func (i reviewer) Page(p control.Peer, q control.Request) (control.Page, error) {
	b, err := i.x.command(i.ctx, p.Node, q)
	if err != nil {
		return control.Page{}, err
	}
	return control.ParsePage(b)
}
func (i reviewer) Confirm(p control.Peer, r control.Request) (control.Request, error) {
	// A fresh authenticated 42 on a new xid must still prove the same
	// closed, empty generation after the entire first pass.
	q := control.Request{Object: r.Object, Method: 42, Expected: r.Expected, Op: r.Op, Limit: 1}
	page, err := i.Page(p, q)
	if err != nil {
		return control.Request{}, err
	}
	if page.Next != control.End || len(page.Blockers) != 0 {
		return control.Request{}, control.ErrAgain
	}
	r.Version = page.Version
	r.Pending = 0
	r.Digest = control.BlockerDigest(page.Blockers)
	return r, nil
}
func (i reviewer) Complete(source control.Peer, gate uint64, expected []control.Peer) bool {
	x := i.x
	if source != x.peers[1] || gate != source.Boot || !slices.Equal(expected, x.peers[2:]) || x.inventory() != nil {
		return false
	}
	r, err := x.evac.gate.Receipt()
	if err != nil || r.Version != i.local.Version || r.Pending != 0 {
		return false
	}
	st := x.node().Status()
	if !st.Valid || st.Leader == 0 || st.Leader == 1 || st.Normal != 2 {
		return false
	}
	for _, p := range expected {
		link := x.node().Association(p.Node)
		if link == nil || link.Peer() != portal.Peer(p) {
			return false
		}
	}
	return true
}

// WithdrawalRecorded reports only the local, durable census result. The
// caller must still wait for Review to complete the handoff to B.
func (x *Exercise) WithdrawalRecorded() bool {
	e := &x.evac
	e.mu.Lock()
	defer e.mu.Unlock()
	return x.self == 1 && e.gate != nil && e.gate.CanShutdown()
}

// Review is explicitly invoked by A after Run. Its conclusion covers only
// the configured census. Integrators must register every deployed service
// (or supply audited absence) before treating it as machine-wide evidence.
func (x *Exercise) Review(ctx context.Context) error {
	if x.self != 1 {
		return control.ErrDenied
	}
	e := &x.evac
	t := time.Now()
	defer func() { x.ep.meter.review.Store(uint64(time.Since(t))); x.report() }()
	e.running.Lock()
	defer e.running.Unlock()
	if err := x.start(ctx); err != nil {
		return err
	}
	e.mu.Lock()
	err := x.openBarrier()
	e.received = [4]bool{}
	e.mu.Unlock()
	if err != nil {
		return err
	}
	if err = x.node().Relinquish(ctx); err != nil {
		return err
	}
	for id := uint64(2); id <= 3; id++ {
		if _, err = x.rpc(ctx, id, x.barrier()); err != nil {
			return err
		}
	}
	if err = x.wait(ctx, func() bool { e.mu.Lock(); defer e.mu.Unlock(); return e.received[2] && e.received[3] }); err != nil {
		return err
	}
	e.mu.Lock()
	r, err := x.reviewInventory(ctx)
	e.mu.Unlock()
	if err != nil {
		return err
	}
	// Keep serving the authenticated query until B has observed the
	// durable decision. A transient link loss is never a withdrawal proof.
	if err = x.wait(ctx, func() bool { e.mu.Lock(); defer e.mu.Unlock(); return e.acknowledged }); err != nil {
		return err
	}
	x.ep.meter.services.Store(uint64(len(e.services) + 1))
	x.logf("GLENDA:REVIEW gate=%d reports=2 passes=2 local-services=%d leader=%d stable=true observed-by=B", r.Gate, 1+len(e.services), x.node().Status().Leader)
	return nil
}

func (x *Exercise) reviewInventory(ctx context.Context) (control.Request, error) {
	e := &x.evac
	if err := x.inventory(); err != nil {
		return control.Request{}, err
	}
	r, err := e.gate.Receipt()
	if err != nil {
		return control.Request{}, err
	}
	return r, e.gate.Review(reviewer{x, ctx, r})
}

// observeWithdrawal uses the original evacuation Op and A's exact boot.
// Neither activation of the new writer nor a broken peer link establishes
// that A has finished its final census. A keeps the control endpoint open
// until B returns its existing, immutable receipt after reading Settled.
func (x *Exercise) observeWithdrawal(ctx context.Context) error {
	e := &x.evac
	if err := x.wait(ctx, e.inspected.Load); err != nil {
		return err
	}
	q := x.barrier()
	query := control.Request{Method: 7, Family: control.Evacuation, Object: q.Object, Op: q.Op, Expected: q.Expected}
	for {
		s, err := x.rpc(ctx, 1, query)
		if err != nil {
			return err
		}
		if s.Peer != q.Source || s.Generation != q.Gate {
			return control.ErrDenied
		}
		if s.Phase == control.Settled && s.Reason == control.Clear && s.Progress == 0 {
			break
		}
		if s.Phase != control.Draining {
			return control.ErrDenied
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(100 * time.Millisecond):
		}
	}
	e.mu.Lock()
	r, err := e.gate.Receipt()
	e.mu.Unlock()
	if err != nil {
		return err
	}
	if r.Pending != 0 || r.Gate != q.Gate || r.Op != q.Op {
		return control.ErrDenied
	}
	x.logf("GLENDA:REVIEW B observed gate=%d source=%d decision=settled pending=0 version=%d", r.Gate, q.Source.Boot, r.Version)
	s, err := x.rpc(ctx, 1, r)
	if err != nil {
		// A may have already received the duplicate and been powered off
		// before its reply. The authenticated query above is authoritative.
		if errors.Is(err, portal.ErrUnknown) {
			return nil
		}
		return err
	}
	if s.Phase != control.Settled || s.Reason != control.Clear || s.Progress != 0 || s.Peer != q.Source || s.Generation != q.Gate {
		return control.ErrDenied
	}
	return nil
}
