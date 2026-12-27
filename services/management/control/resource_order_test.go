package control

import (
	"slices"
	"testing"
)

// Recover a journal whose records arrived in issuance order, then add an
// earlier ID. Existing branches, method sets and authority stay attached.
func TestResourceIssuanceOrder(t *testing.T) {
	e := env{self: a}
	io := &policy{bound: true}
	r, err := OpenResource(e.local(), root, 1, io)
	ok(t, err)
	add := func(id ID, serial uint64) Request {
		q := Request{Method: 3, Object: root, Expected: 1, Op: Op{11, serial}, Receiver: b, Point: c,
			Bind: Binding{ID{11, 1}, ID{11, 2}, id, 2, root, 1, "glenda.storage.Block@1.2.0", []uint32{uint32(serial)}}}
		call(t, r, a, q)
		call(t, r, a, Request{Method: 4, Object: root, Expected: 1, Op: q.Op, Branch: id, BranchGen: 2, Point: c})
		return q
	}
	var requests []Request
	for i := uint64(1); i <= 15; i++ {
		requests = append(requests, add(ID{10 + i%3, 16 - i}, i))
	}
	slices.Reverse(r.j.v.Branches)
	ok(t, r.j.save(r.j.v))
	persisted := slices.Clone(e.data)
	r, err = OpenResource(e.local(), root, 1, io)
	ok(t, err)
	if !slices.Equal(persisted, e.data) {
		t.Fatal("recovery changed the journal")
	}
	requests = append(requests, add(ID{2, 1}, 101))
	seq := r.j.seq
	for _, req := range requests {
		id, method := req.Bind.Branch, req.Bind.Methods[0]
		if !r.CanUse(id, 2, c, method) || r.CanUse(id, 2, c, method+1) ||
			r.CanUse(id, 1, c, method) || r.CanUse(id, 2, b, method) {
			t.Fatalf("authority mismatch for %v", id)
		}
		call(t, r, a, req)
		state := call(t, r, a, Request{Method: 7, Object: root, Op: req.Op, Family: Branch})
		if state.Phase != Active || r.j.seq != seq {
			t.Fatalf("non-idempotent lookup of %v", id)
		}
	}
	if r.CanUse(ID{2, 99}, 2, c, 101) {
		t.Fatal("lookup returned a neighbour")
	}
	io.bound = false
	if r.CanUse(requests[0].Bind.Branch, 2, c, 1) {
		t.Fatal("cached live grant")
	}
	r.j.v.Branches[5].ID = r.j.v.Branches[1].ID
	ok(t, r.j.save(r.j.v))
	if _, err := OpenResource(e.local(), root, 1, io); err != ErrDisk {
		t.Fatalf("duplicate identity on reopen: %v", err)
	}
}

func TestBranchPopulation(t *testing.T) {
	for _, n := range []int{0, 1, 8, 128, 129, 4096} {
		v := branchSet{Branches: make([]branchRecord, n)}
		for i := range v.Branches {
			v.Branches[i].ID = ID{uint64(i/32 + 1), uint64(2*(i%32) + 1)}
		}
		for i := range v.Branches {
			want := &v.Branches[i]
			gap := want.ID
			gap.Serial++
			if v.lookup(want.ID) != want || v.lookup(gap) != nil {
				t.Fatalf("wrong identity at %d/%d", i, n)
			}
		}
		if v.lookup(ID{99_999, 99_999}) != nil || v.lookup(ID{}) != nil {
			t.Fatalf("accepted unknown branch in %d rows", n)
		}
	}
}

func TestRegistrationIdentityMatchesWire(t *testing.T) {
	q := Request{Method: 3, Object: root, Expected: 1, Op: op, Receiver: b, Point: c,
		Parent: ID{11, 9}, ParentGen: 1,
		Bind: Binding{ID{11, 1}, ID{11, 2}, ID{11, 3}, 2, root, 1, "glenda.storage.Block@1.2.0", []uint32{1, 2}}}
	_, err := q.MarshalBinary()
	ok(t, err)
	for i, change := range []func(*Request){
		func(*Request) {},
		func(p *Request) { p.Amount++ }, // unrelated union member
		func(p *Request) { p.Op.Serial++ },
		func(p *Request) { p.Object.Sub++ },
		func(p *Request) { p.Expected++ },
		func(p *Request) { p.Parent.Serial++ },
		func(p *Request) { p.ParentGen++ },
		func(p *Request) { p.Receiver.Boot++ },
		func(p *Request) { p.Point.Boot++ },
		func(p *Request) { p.Bind.Actor.Serial++ },
		func(p *Request) { p.Bind.Partition.Serial++ },
		func(p *Request) { p.Bind.Branch.Serial++ },
		func(p *Request) { p.Bind.BranchGen++ },
		func(p *Request) { p.Bind.Object.Sub++ },
		func(p *Request) { p.Bind.OwnerGen++ },
		func(p *Request) { p.Bind.Protocol = "glenda.storage.Block@1.2.1" },
		func(p *Request) { p.Bind.Methods = []uint32{1, 3} },
		func(p *Request) { p.Bind.Methods = []uint32{1} },
	} {
		other := q
		change(&other)
		if sameRegistration(&q, &other) != same(q, other) {
			t.Fatalf("wire equivalence changed in case %d", i)
		}
	}
}
