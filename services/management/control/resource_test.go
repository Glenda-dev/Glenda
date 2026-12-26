package control

import (
	"slices"
	"testing"
)

type policy struct{ bound, verified bool }

func (p *policy) Register(manager Peer, q Request) ([]Path, error) {
	return []Path{
		{Holder: b, Range: q.Object, AccessGen: q.Bind.BranchGen, Path: Pending},
		{Holder: c, Range: q.Object, AccessGen: q.Bind.BranchGen, Path: CPU},
		{Holder: c, Range: q.Object, AccessGen: q.Bind.BranchGen, Path: RDMA, Offset: 4096, Bytes: 4096},
	}, nil
}
func (*policy) Prepared(manager Peer, registration Request) bool { return true }
func (p *policy) Bound(Request) bool                             { return p.bound }
func (p *policy) Verify(Peer, Request) bool                      { return p.verified }

func TestRevoke(t *testing.T) {
	e := env{self: a}
	io := &policy{}
	r, err := OpenResource(e.local(), root, 1, io)
	ok(t, err)
	parent, child := ID{11, 4}, ID{11, 5}
	q := Request{Method: 3, Object: root, Expected: 1, Op: op, Receiver: b, Point: c, Bind: Binding{ID{11, 1}, ID{11, 2}, parent, 2, root, 1, "glenda.storage.Block@1.2.0", []uint32{1, 2}}}
	call(t, r, a, q)
	activate := Request{Method: 4, Object: root, Expected: 1, Op: op, Branch: parent, BranchGen: 2, Point: c}
	call(t, r, a, activate)
	if r.CanUse(parent, 2, c, 2) {
		t.Fatal("BIND absent")
	}
	io.bound = true
	if !r.CanUse(parent, 2, c, 2) || r.CanUse(parent, 2, c, 3) {
		t.Fatal("method escalation")
	}
	q.Parent = parent
	q.ParentGen = 2
	q.Bind.Branch = child
	q.Op.Serial++
	q.Bind.Methods = []uint32{3}
	reject(t, r, a, q)
	q.Bind.Methods = []uint32{2}
	call(t, r, a, q)
	close := Request{Method: 5, Op: Op{11, 904}, Object: root, Expected: 1, Branch: parent, BranchGen: 2}
	if call(t, r, a, close).Progress != 6 {
		t.Fatal("pending child omitted")
	}
	if r.CanUse(parent, 2, c, 2) {
		t.Fatal("closed")
	}
	childClose := close
	childClose.Branch = child
	childClose.Op.Serial++
	if call(t, r, a, childClose).Progress != 3 {
		t.Fatal("overlap")
	}
	activate.Branch = child
	activate.Op = q.Op
	reject(t, r, a, activate)
	reject(t, r, a, q)
	r, err = OpenResource(e.local(), root, 1, io)
	ok(t, err)
	var index uint64
	for _, v := range []Request{close, childClose} {
		for _, path := range []uint32{Pending, CPU, RDMA} {
			index++
			ev := Evidence{Branch: v.Branch, Holder: c, Range: root, AccessGen: 2, Path: path, Kind: 1, Issuer: ID{13, 1}, Record: ID{13, index}}
			if path == Pending {
				ev.Holder = b
			}
			if path == RDMA {
				ev.Offset = 4096
				ev.Bytes = 4096
				ev.Kind = 2
			}
			proof := Request{Method: 6, Op: v.Op, Object: root, Expected: 1, Evidence: ev}
			io.verified = false
			reject(t, r, ev.Holder, proof)
			io.verified = true
			if path == RDMA {
				proof.Evidence.Bytes = 1
				reject(t, r, ev.Holder, proof)
				proof.Evidence = ev
			}
			call(t, r, ev.Holder, proof)
			if remaining := call(t, r, a, close).Progress; remaining != 6-index {
				t.Fatal(remaining)
			}
		}
	}
	if call(t, r, a, close).Phase != Settled {
		t.Fatal("not settled")
	}
}
func TestDirectory(t *testing.T) {
	k := [16]byte{3}
	x := HintNodes(k, root.ID, []uint64{1, 2, 3})
	if len(x) != 2 || !slices.Equal(x, HintNodes(k, root.ID, []uint64{3, 2, 1, 1})) {
		t.Fatal(x)
	}
	d := Directory{Verify: func(Peer, Request) bool { return true }}
	q := Request{Method: 2, Op: op, Object: root, Expected: 7, Owner: a, OwnerGen: 7}
	call(t, &d, a, q)
	q.Owner = b
	reject(t, &d, b, q)
	q.Method = 1
	reject(t, &d, c, q)
}
func TestBudget(t *testing.T) {
	h, r := env{self: a}, env{self: b}
	const unit = 1 << 30
	max := [4]uint64{64 * unit}
	initial := [4]uint64{32 * unit}
	src, err := OpenDomain(h.local(), root, 1, max, initial)
	ok(t, err)
	dst, err := OpenDomain(r.local(), root, 1, max, initial)
	ok(t, err)
	q := Request{Method: 10, Op: op, Object: root, Expected: 1, Unit: 1, Amount: 8 * unit, From: a, To: b}
	_, err = src.Hold(q)
	ok(t, err)
	src, err = OpenDomain(h.local(), root, 1, max, initial)
	ok(t, err)
	receipt := call(t, dst, a, q)
	dst, err = OpenDomain(r.local(), root, 1, max, initial)
	ok(t, err)
	if call(t, dst, a, q) != receipt {
		t.Fatal("repeat")
	}
	if src.Available()[0] != 24*unit || dst.Available()[0] != 40*unit {
		t.Fatal("inflated")
	}
	ok(t, src.Received(b, q, receipt))
	ok(t, src.Received(b, q, receipt))
	q.Amount++
	reject(t, dst, a, q)
	if _, err = src.Hold(q); err == nil {
		t.Fatal("altered")
	}
}

type checks struct{ permit, stopped bool }

func (*checks) Available(Peer, Request) bool         { return true }
func (x *checks) Permit(Peer, Request) bool          { return x.permit }
func (x *checks) UnusedOrStopped(Peer, Request) bool { return x.stopped }
func TestReservation(t *testing.T) {
	e := env{self: c}
	x := &checks{}
	capacity := [4]uint64{40}
	p, err := OpenProvider(e.local(), root, 1, capacity, x)
	ok(t, err)
	q := Request{Method: 11, Op: op, Object: root, Expected: 1, Plan: ID{11, 11}, Unit: 1, Amount: 12, Target: b}
	call(t, p, a, q)
	lock := Request{Method: 12, Object: root, Expected: 1, Op: Op{11, 902}, Plan: q.Plan, Reservations: []ID{{11, 100}}}
	reject(t, p, a, lock)
	lock.Reservations = []ID{{op.Epoch, op.Serial}}
	call(t, p, a, lock)
	if p.Consume(a, op) == nil {
		t.Fatal("one promise cannot release target")
	}
	x.permit = true
	ok(t, p.Consume(a, op))
	p, err = OpenProvider(e.local(), root, 1, capacity, x)
	ok(t, err)
	if p.Consume(a, op) == nil {
		t.Fatal("duplicate dispatch")
	}
	release := Request{Method: 13, Object: root, Expected: 1, Op: op, Plan: q.Plan}
	reject(t, p, a, release)
	x.stopped = true
	call(t, p, a, release)
	call(t, p, a, release)
	if p.Available() != capacity {
		t.Fatal("incorrect release")
	}
}

func TestLastUnit(t *testing.T) {
	e := env{self: a}
	capacity := [4]uint64{1}
	d, err := OpenDomain(e.local(), root, 1, capacity, capacity)
	ok(t, err)
	q := Request{Method: 11, Object: root, Expected: 1, Amount: 1, Unit: 1, Target: b, Plan: ID{11, 33}, Op: op}
	next := q
	next.Op.Serial++
	ok(t, d.Charge(q, Prepared, nil))
	if d.Charge(next, Prepared, nil) != ErrAgain {
		t.Fatal("same last unit allocated twice")
	}
	ok(t, d.Charge(q, Active, nil))
	ok(t, d.Charge(q, Isolated, nil))
	d, err = OpenDomain(e.local(), root, 1, capacity, capacity)
	ok(t, err)
	s, err := d.Count(1)
	ok(t, err)
	if s != (Accounting{Quarantined: 1}) {
		t.Fatal(s)
	}
	if d.Charge(q, Settled, nil) == nil || d.Charge(q, Active, nil) == nil {
		t.Fatal("unproven reuse")
	}
	ok(t, d.Charge(q, Settled, func(Request) bool { return true }))
	ok(t, d.Charge(next, Prepared, nil))
	if d.Charge(q, Prepared, nil) == nil {
		t.Fatal("old op reused")
	}
}

func TestOldProviderCannotUseRestoredPromise(t *testing.T) {
	for _, locked := range []bool{false, true} {
		e := env{self: c}
		x := &checks{permit: true}
		capacity := [4]uint64{1}
		p, err := OpenProvider(e.local(), root, 1, capacity, x)
		ok(t, err)
		r := Request{Method: 11, Op: op, Object: root, Expected: 1, Plan: ID{11, 21}, Unit: 1, Amount: 1, Target: b}
		lock := Request{Method: 12, Object: root, Expected: 1, Op: Op{11, 812}, Plan: r.Plan, Reservations: []ID{{op.Epoch, op.Serial}}}
		st := call(t, p, a, r)
		if locked {
			call(t, p, a, lock)
			st.Phase = Decided
		}
		e.self.Boot++
		if _, err = OpenProvider(e.local(), root, 1, [4]uint64{2}, x); err != ErrDenied {
			t.Fatal("resized", err)
		}
		p, err = OpenProvider(e.local(), root, 1, capacity, x)
		ok(t, err)
		if have, err := p.Inspect(a, r); err != nil || have != st {
			t.Fatal(have, st, err)
		}
		if !locked {
			reject(t, p, a, lock)
		}
		if err = p.Consume(a, op); err != ErrDenied || p.Available()[0] != 0 {
			t.Fatal("old promise executed", err)
		}
		if _, err = p.Inspect(b, r); err != ErrDenied {
			t.Fatal("wrong placer", err)
		}
		r.Amount++
		if _, err = p.Inspect(a, r); err != ErrDenied {
			t.Fatal("altered", err)
		}
	}
}

func TestLostQuotaReceiptKeepsOriginalDestination(t *testing.T) {
	h, r := env{self: a}, env{self: b}
	capacity, initial := [4]uint64{64}, [4]uint64{32}
	src, err := OpenDomain(h.local(), root, 1, capacity, initial)
	ok(t, err)
	dst, err := OpenDomain(r.local(), root, 1, capacity, initial)
	ok(t, err)
	q := Request{Method: 10, Op: op, Object: root, Expected: 1, Unit: 1, Amount: 8, From: a, To: b}
	s, err := src.Hold(q)
	ok(t, err)
	taken := call(t, dst, a, q)
	h.self.Boot++
	r.self.Boot++
	src, err = OpenDomain(h.local(), root, 1, capacity, initial)
	ok(t, err)
	dst, err = OpenDomain(r.local(), root, 1, capacity, initial)
	ok(t, err)
	if got, e := src.InspectTransfer(q); e != nil || got != s {
		t.Fatal(got, e)
	}
	if got, e := dst.InspectTransfer(q); e != nil || got != taken {
		t.Fatal(got, e)
	}
	if _, e := src.Hold(q); e != ErrDenied {
		t.Fatal(e)
	}
	if err = src.Received(b, q, taken); err != ErrDenied {
		t.Fatal(err)
	}
	if v, e := src.Count(1); e != nil || v != (Accounting{Available: 24, Pending: 8}) || dst.Available()[0] != 40 {
		t.Fatal(v, e)
	}
	q.To = c
	if _, e := src.InspectTransfer(q); e != ErrDenied {
		t.Fatal(e)
	}
}
