package migration

import (
	"bytes"
	"crypto/sha256"
	"glenda/services/management/control"
	"testing"
)

func allow(Peer, Request) bool { return true }
func machine(t *testing.T, f uint32, self Peer, h Hooks) *Machine {
	t.Helper()
	if h.Authorize == nil {
		h.Authorize = allow
	}
	if h.Admit == nil {
		h.Admit = allow
	}
	if h.Proof == nil {
		h.Proof = allow
	}
	m, e := NewMachine(Options{Family: f, Self: self, Coordinator: peer, Owner: peer, Root: ref, Generation: 8, Participants: []Peer{peer, other}, Target: Target{id, id, 4, 183, 2, 520, digest, digest, func(x Thread) bool { return x.Point == 7 }}, Hooks: h})
	if e != nil {
		t.Fatal(e)
	}
	return m
}
func req(n uint32, b any) Request { return Request{n, op, ref, 8, b} }
func apply(t *testing.T, m *Machine, p Peer, q Request, b []byte) State {
	t.Helper()
	s, e := m.Apply(p, q, b)
	if e != nil {
		t.Fatalf("apply %d: %v", q.Method, e)
	}
	if x, e := m.Apply(p, q, nil); e != nil || s != x {
		t.Fatalf("lost %d: %v %v", q.Method, x, e)
	}
	return s
}
func reject(t *testing.T, m *Machine, p Peer, q Request, b []byte) {
	t.Helper()
	if _, e := m.Apply(p, q, b); e == nil {
		t.Fatalf("accepted %d", q.Method)
	}
}
func block(b []byte) Block {
	return Block{Token{Slot: 1, Generation: 2}, uint64(len(b)), sha256.Sum256(b)}
}
func TestThreadReconcile(t *testing.T) {
	proof, quorum, ready, known := false, true, false, false
	stops, installs, runs, retires := 0, 0, 0, 0
	th := Thread{ThreadPrefix{id, 4, id, digest, digest, 7, 2, 0, Context{Machine: 183, PC: 65536, SP: 131072, ExtKind: 2, ExtBytes: 520}}, make([]byte, 520)}
	h := Hooks{
		Reserve: func(Op, PrepareThread) error { return nil }, Admit: func(Peer, Request) bool { return quorum },
		Ready: func(_ Op, g uint64, w StopWitness) bool { return ready && g == 9 && w.Valid() },
		Stop:  func(Op) (Thread, StopWitness, error) { stops++; return th, StopWitness{1, 2, 3}, nil },
		Install: func(_ Op, x Thread) (StopWitness, error) {
			installs++
			if x.Context != th.Context {
				t.Fatal("context")
			}
			return StopWitness{4, 5, 6}, nil
		},
		Retire:       func(Op, uint64) error { retires++; return nil },
		Resume:       func(Op, uint64) error { runs++; return control.ErrAgain },
		InspectStart: func(Op, uint64) (bool, bool) { return runs == 1, known },
	}
	a := machine(t, ThreadFamily, peer, h)
	h.Proof = func(_ Peer, q Request) bool { return q.Method != 53 || proof }
	b := machine(t, ThreadFamily, other, h)
	prepare := req(50, PrepareThread{1, peer, other, id, 4, 12, id})
	reject(t, b, other, prepare, nil)
	for _, m := range []*Machine{a, b} {
		apply(t, m, peer, prepare, nil)
		m.mu.Lock()
		open := m.acceptsImage(op) && !m.acceptsImage(Op{Epoch: op.Epoch, Serial: op.Serial + 1})
		m.mu.Unlock()
		if !open {
			t.Fatal("authorization changed during concurrent inspection")
		}
	}
	data, e := a.Freeze(op)
	if e != nil {
		t.Fatal(e)
	}
	if d, e := a.Freeze(op); e != nil || !bytes.Equal(d, data) {
		t.Fatal("source cut changed")
	}
	slot := block(data)
	stage := req(51, StageThread{12, slot})
	reject(t, b, other, stage, data)
	reject(t, b, peer, stage, data[1:])
	apply(t, b, peer, stage, data)
	slot.Token.Generation++
	apply(t, b, peer, req(51, StageThread{12, slot}), nil)
	report := req(52, ReportThread{1, 0, 12, slot.Digest})
	reject(t, a, other, report, nil)
	apply(t, a, peer, report, nil)
	commit := req(53, DecideThread{Choice{Decision: control.Commit}, 9, slot.Digest})
	reject(t, a, peer, commit, nil)
	reject(t, b, peer, commit, nil)
	apply(t, a, other, req(52, ReportThread{2, 0, 12, slot.Digest}), nil)
	quorum = false
	reject(t, a, peer, commit, nil)
	quorum = true
	apply(t, a, peer, commit, nil)
	proof = true
	quorum = false
	apply(t, b, peer, commit, nil)
	if a.acceptsImage(op) || b.acceptsImage(op) || b.runningAt(op, other, 9, control.Active) {
		t.Fatal("decision still accepts staging or authorized early release")
	}
	if _, e = b.Activate(op); e == nil || runs != 0 {
		t.Fatal("started before dependencies ready")
	}
	ready = true
	for range 2 {
		if _, e = b.Activate(op); e == nil {
			t.Fatal("lost first start")
		}
	}
	known = true
	for range 2 {
		if s, e := b.Activate(op); e != nil || s.Phase != control.Active || s.Peer != other {
			t.Fatal(s, e)
		}
		if s, e := a.Activate(op); e != nil || s.Phase != control.Settled {
			t.Fatal(s, e)
		}
	}
	if stops != 1 || installs != 1 || runs != 1 || retires != 1 {
		t.Fatal(stops, installs, runs, retires)
	}
	reject(t, b, peer, req(53, DecideThread{Choice{Decision: control.Abort}, 8, slot.Digest}), nil)
	if !a.runningAt(op, other, 9, control.Settled) || !b.runningAt(op, other, 9, control.Active) ||
		b.runningAt(op, peer, 9, control.Active) || b.runningAt(op, other, 8, control.Active) {
		t.Fatal("wrong growth permission")
	}
	apply(t, b, peer, prepare, nil)
	if b.acceptsImage(op) {
		t.Fatal("replay reauthorized staging")
	}
	b.Close()
	if b.acceptsImage(op) || b.runningAt(op, other, 9, control.Active) {
		t.Fatal("stale permission")
	}
}

func TestWithdrawClosesImageTransfer(t *testing.T) {
	m := machine(t, ThreadFamily, other, Hooks{
		Reserve: func(Op, PrepareThread) error { return nil }, Withdraw: func(Op) error { return nil },
	})
	prepare := req(50, PrepareThread{1, peer, other, id, 4, 12, id})
	if m.acceptsImage(op) {
		t.Fatal("early image transfer")
	}
	apply(t, m, peer, prepare, nil)
	if !m.acceptsImage(op) {
		t.Fatal("prepared thread rejected")
	}
	if _, e := m.Handle(peer, control.Request{Method: 8, Object: ref, Expected: 8, Op: op, Family: ThreadFamily}); e != nil {
		t.Fatal(e)
	}
	apply(t, m, peer, prepare, nil)
	if m.acceptsImage(op) {
		t.Fatal("withdrew but still accepts image transfer")
	}
}

func TestMapFence(t *testing.T) {
	r := rec(5, Mapping{4096, 8192, ref, 0, 3, 3, 1, 2, 0})
	r.Generation++
	data := wire(t, r)
	n, pub := 0, 0
	m := machine(t, MapFamily, peer, Hooks{Prepare: func(Op, Mapping) error { return nil }, Fence: func(Op, SealMap) error {
		n++
		if n == 1 {
			return control.ErrAgain
		}
		return nil
	}, Publish: func(Op, PublishMap) error { pub++; return nil }})
	apply(t, m, peer, req(60, PrepareMap{12, 4, block(data)}), data)
	stale := req(61, ReportMap{12, 1, 0, id})
	reject(t, m, peer, stale, nil)
	seal := req(62, SealMap{12, 0, 4096})
	reject(t, m, peer, seal, nil)
	reject(t, m, peer, req(62, SealMap{12, 4096, 4096}), nil)
	reject(t, m, other, stale, nil)
	apply(t, m, peer, seal, nil)
	publish := req(63, PublishMap{Choice{Decision: control.Commit}, 12, 9, block(data)})
	for _, p := range []Peer{peer, other} {
		for _, step := range []uint32{2, 4} {
			reject(t, m, peer, publish, data)
			apply(t, m, p, req(61, ReportMap{12, step, 0, id}), nil)
		}
	}
	if s := apply(t, m, peer, publish, data); s.Phase != control.Active || s.Generation != 9 || n != 2 || pub != 1 {
		t.Fatal(s, n, pub)
	}
	reject(t, m, peer, stale, nil)
}

func TestStopLostCannotAbortOrCommit(t *testing.T) {
	attempts := 0
	th := Thread{ThreadPrefix{id, 4, id, digest, digest, 7, 2, 0, Context{Machine: 183, PC: 65536, SP: 131072, ExtKind: 2, ExtBytes: 520}}, make([]byte, 520)}
	h := Hooks{Reserve: func(Op, PrepareThread) error { return nil }, Withdraw: func(Op) error { t.Fatal("withdrew while stop uncertain"); return nil },
		Stop: func(Op) (Thread, StopWitness, error) {
			attempts++
			if attempts == 1 {
				return Thread{}, StopWitness{}, control.ErrAgain
			}
			return th, StopWitness{11, 14, 9}, nil
		}}
	m := machine(t, ThreadFamily, peer, h)
	apply(t, m, peer, req(50, PrepareThread{1, peer, other, id, 4, 12, id}), nil)
	if _, e := m.Freeze(op); e != control.ErrAgain {
		t.Fatal(e)
	}
	reject(t, m, peer, req(53, DecideThread{Choice{Decision: control.Abort}, 8, Digest{}}), nil)
	if _, e := m.Handle(peer, control.Request{Op: op, Method: 8, Family: ThreadFamily, Object: ref, Expected: 8}); e == nil {
		t.Fatal("unresolved withdrawal")
	}
	data, e := m.Freeze(op)
	if e != nil {
		t.Fatal(e)
	}
	apply(t, m, peer, req(53, DecideThread{Choice{Decision: control.Abort}, 8, sha256.Sum256(data)}), nil)
	if _, e = m.Freeze(op); e == nil {
		t.Fatal("stale freeze")
	}
}
func TestRouteUnknownPinsRequest(t *testing.T) {
	calls := 0
	m := machine(t, WaitFamily, peer, Hooks{Hold: func(Op, HoldWait) error { return nil }, Route: func(Op, RouteWait) error {
		calls++
		if calls == 1 {
			return control.ErrAgain
		}
		return nil
	}})
	apply(t, m, peer, req(70, HoldWait{ref, Op{Epoch: 22, Serial: 3}, peer, other, 12}), nil)
	route := req(71, RouteWait{Choice{Decision: control.Commit}, id, 13})
	reject(t, m, peer, route, nil)
	reject(t, m, peer, req(71, RouteWait{Choice{Decision: control.Abort}, id, 12}), nil)
	apply(t, m, peer, route, nil)
	if calls != 2 {
		t.Fatal(calls)
	}
}
func TestMapOldPermissionCannotReachNewBacking(t *testing.T) {
	old := Mapping{4096, 8192, ref, 0, 3, 3, 1, 2, 0}
	active := old
	grant, publication := 0, 0
	m := machine(t, MapFamily, peer, Hooks{
		Prepare: func(Op, Mapping) error { grant++; return nil },
		Fence:   func(Op, SealMap) error { return nil },
		Publish: func(_ Op, p PublishMap) error { publication++; active.Backing.Sub++; return nil },
	})
	original := wire(t, rec(MapKind, old))
	first := req(60, PrepareMap{12, 4, block(original)})
	apply(t, m, peer, first, original)
	for _, node := range []Peer{peer, other} {
		apply(t, m, node, req(61, ReportMap{12, 1, 0, id}), nil)
	}
	next := old
	next.Backing.Sub++
	r := rec(MapKind, next)
	r.Cut = 13
	changed := wire(t, r)
	command := func(n uint32, v any) Request { return Request{n, Op{Epoch: 17, Serial: 20}, ref, 8, v} }
	reject(t, m, peer, command(60, PrepareMap{13, 4, block(changed)}), changed)
	r.Generation++
	changed = wire(t, r)
	apply(t, m, peer, command(60, PrepareMap{13, 4, block(changed)}), changed)
	reject(t, m, peer, command(62, SealMap{13, 4096, 8192}), nil)
	apply(t, m, peer, command(62, SealMap{13, 0, 8192}), nil)
	for _, node := range []Peer{peer, other} {
		for _, v := range []uint32{2, 4} {
			apply(t, m, node, command(61, ReportMap{13, v, 0, id}), nil)
		}
	}
	apply(t, m, peer, command(63, PublishMap{Choice{Decision: control.Commit}, 13, 9, block(changed)}), changed)
	// A valid old receipt can be queried but must not reinstall the old mapping.
	apply(t, m, peer, first, original)
	first.Op.Serial += 3
	reject(t, m, peer, first, original)
	if grant != 2 || publication != 1 || active.Backing != next.Backing {
		t.Fatal(grant, publication, active)
	}
}

func TestPairListPermission(t *testing.T) {
	_, _, pair, _ := splitFixture(t)
	for _, outcome := range []uint32{0, control.Abort, control.Commit} {
		m := machine(t, WaitFamily, other, Hooks{
			HoldPair:  func(Op, PreparePair) error { return nil },
			ApplyPair: func(Op, DecidePair, []Waiter) error { return nil },
			Withdraw:  func(Op) error { return nil },
		})
		if m.acceptsPairList(op) {
			t.Fatal("before reservation")
		}
		prepare := req(72, pair)
		apply(t, m, peer, prepare, nil)
		m.mu.Lock()
		allowed := m.acceptsPairList(op) && !m.acceptsPairList(Op{Epoch: op.Epoch, Serial: op.Serial + 1}) && !m.acceptsImage(op)
		m.mu.Unlock()
		if !allowed {
			t.Fatal("pair permission must survive simultaneous inspection")
		}
		if outcome == 0 {
			if _, e := m.Handle(peer, control.Request{Method: 8, Object: ref, Expected: 8, Op: op, Family: WaitFamily}); e != nil {
				t.Fatal(e)
			}
		} else {
			apply(t, m, peer, req(73, DecidePair{Choice: Choice{Decision: outcome}, YGen: pair.YGen}), nil)
		}
		apply(t, m, peer, prepare, nil)
		if m.acceptsPairList(op) != (outcome == control.Commit) {
			t.Fatal("wrong duplicate authorization", outcome)
		}
		m.Close()
		if m.acceptsPairList(op) {
			t.Fatal("closed")
		}
	}
}
