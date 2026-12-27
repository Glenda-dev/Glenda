package control

import (
	"bytes"
	"cmp"
	"crypto/sha256"
	"slices"
	"sort"
)

// HintNodes selects up to two candidates from the caller's allowed partition
// and a single membership view. It confers no authority over an object.
func HintNodes(cluster [16]byte, root ID, nodes []uint64) []uint64 {
	scores := map[uint64]Digest{}
	var out []uint64
	for _, id := range nodes {
		if _, ok := scores[id]; ok || id == 0 {
			continue
		}
		var e encoder
		e = append(e, cluster[:]...)
		e.id(root)
		e.u64(id)
		scores[id] = sha256.Sum256(e)
		out = append(out, id)
	}
	slices.SortFunc(out, func(a, b uint64) int {
		x, y := scores[a], scores[b]
		return cmp.Or(bytes.Compare(y[:], x[:]), cmp.Compare(a, b))
	})
	return out[:min(len(out), 2)]
}

type Hint struct {
	Owner      Peer
	Generation uint64
}
type Directory struct {
	Verify func(Peer, Request) bool
	hints  map[ID]Hint
}

func (d *Directory) Handle(peer Peer, q Request) ([]byte, error) {
	if _, err := q.MarshalBinary(); err != nil {
		return nil, err
	}
	if !peer.Valid() || d.Verify == nil || !d.Verify(peer, q) {
		return nil, ErrDenied
	}
	k := q.Object.ID
	old := d.hints[k]
	switch q.Method {
	case 1:
		if !old.Owner.Valid() {
			return nil, ErrAgain
		}
		var e encoder
		e.peer(old.Owner)
		e.u64(old.Generation)
		return e, nil
	case 2:
		if q.Owner != peer || q.Expected != q.OwnerGen || old.Generation > q.OwnerGen {
			return nil, ErrDenied
		}
		if d.hints == nil {
			d.hints = map[ID]Hint{}
		}
		if old.Generation == q.OwnerGen && old.Owner != peer {
			d.hints[k] = Hint{Generation: old.Generation}
			return nil, ErrAgain
		}
		d.hints[k] = Hint{peer, q.OwnerGen}
		return nil, nil
	}
	return nil, ErrDenied
}

// Path describes one independently drainable responsibility. Requirements
// must include both pending activations and all reachable hardware paths.
type Path struct {
	Holder                   Peer
	Range                    Ref
	Offset, Bytes, AccessGen uint64
	Path                     uint32
}

func (p Path) valid() bool {
	return p.Holder.Valid() && p.Range.ID.Valid() && p.AccessGen != 0 && p.Path >= CPU && p.Path <= Pending && p.Offset+p.Bytes >= p.Offset && (p.Bytes != 0 || p.Offset == 0)
}

type ResourceIO interface {
	// Register verifies an existing authority (never creates a local root),
	// partition import, actor and IDL policy; returns the full access inventory.
	Register(manager Peer, q Request) ([]Path, error)
	// Prepared verifies parent coverage and both participant preparations.
	Prepared(manager Peer, registration Request) bool
	// Bound checks the actual current session, including the IDL digest.
	Bound(registration Request) bool
	// Verify resolves issuer and record on the trusted evidence channel,
	// including the operation, affected range and completed hardware actions.
	Verify(reporter Peer, q Request) bool
}

type link struct {
	Registration Request
	Manager      Peer
	Enabled      bool
	Paths        []Path
}
type branchRecord struct {
	ID, Parent            ID
	Generation, ParentGen uint64
	Links                 []link
	Closed                bool
	Evidence              []Evidence
}
type branchSet struct {
	Generation uint64
	Branches   []branchRecord
	History    []action
}
type action struct {
	Peer    Peer
	Request Request
}
type Resource struct {
	j  *journal[branchSet]
	io ResourceIO
}

func OpenResource(l Local, obj Ref, ownerGen uint64, io ResourceIO) (*Resource, error) {
	if ownerGen == 0 || io == nil {
		return nil, ErrInvalid
	}
	j, err := open(l, "resource", obj, branchSet{Generation: ownerGen})
	if err != nil {
		return nil, err
	}
	if j.v.Generation != ownerGen {
		return nil, ErrDenied
	}
	// Legacy journals kept insertion order. No registration or receipt
	// refers to a slice index, so normalize once on open without a write.
	slices.SortFunc(j.v.Branches, func(a, b branchRecord) int { return branchOrder(a.ID, b.ID) })
	for i, branch := range j.v.Branches {
		if !branch.ID.Valid() || i > 0 && j.v.Branches[i-1].ID == branch.ID {
			return nil, ErrDisk
		}
	}
	return &Resource{j, io}, nil
}

func branchOrder(a, b ID) int {
	return cmp.Or(cmp.Compare(a.Issuer, b.Issuer), cmp.Compare(a.Serial, b.Serial))
}

func (v *branchSet) position(id ID) (int, bool) {
	return sort.Find(len(v.Branches), func(i int) int {
		return branchOrder(id, v.Branches[i].ID)
	})
}

func (v *branchSet) lookup(id ID) *branchRecord {
	// Contiguous scans win on small local tables. Large tables must not
	// walk unrelated bindings on every access or ancestor lookup.
	if len(v.Branches) > 128 {
		if i, ok := v.position(id); ok {
			return &v.Branches[i]
		}
		return nil
	}
	for i := range v.Branches {
		if v.Branches[i].ID == id {
			return &v.Branches[i]
		}
	}
	return nil
}
func (v branchSet) under(r *branchRecord, id ID) bool {
	for r != nil {
		if r.ID == id {
			return true
		}
		r = v.lookup(r.Parent)
	}
	return false
}
func (v branchSet) status(id ID, self Peer) State {
	x := v.lookup(id)
	s := State{Prepared, Clear, x.Generation, self, 0}
	if !x.Closed {
		for i := range x.Links {
			if x.Links[i].Enabled {
				s.Phase = Active
				break
			}
		}
		return s
	}
	s.Phase = Settled
	for i := range v.Branches {
		r := &v.Branches[i]
		if !v.under(r, id) {
			continue
		}
		missing := map[Path]bool{}
		for _, l := range r.Links {
			for _, p := range l.Paths {
				missing[p] = true
			}
		}
		for _, e := range r.Evidence {
			delete(missing, e.path())
		}
		s.Progress += uint64(len(missing))
	}
	if s.Progress != 0 {
		s.Phase, s.Reason = Draining, Hardware
	}
	return s
}
func (e Evidence) path() Path { return Path{e.Holder, e.Range, e.Offset, e.Bytes, e.AccessGen, e.Path} }

func (r *Resource) CanUse(branch ID, gen uint64, point Peer, method uint32) bool {
	x := r.j.v.lookup(branch)
	if r.j.failed || x == nil || x.Closed || x.Generation != gen {
		return false
	}
	for i := range x.Links {
		l := &x.Links[i]
		q := &l.Registration
		if l.Enabled && q.Point == point && slices.Contains(q.Bind.Methods, method) && r.io.Bound(*q) {
			return true
		}
	}
	return false
}
func (r *Resource) Handle(peer Peer, q Request) ([]byte, error) {
	s, err := r.apply(peer, q)
	if err != nil || q.Method == 3 || q.Method == 4 {
		return nil, err
	}
	return s.Bytes(), nil
}
func branchID(q Request) ID {
	switch q.Method {
	case 3:
		return q.Bind.Branch
	case 6:
		return q.Evidence.Branch
	default:
		return q.Branch
	}
}

// Both registrations have passed the CONTROL decoder. Compare the fields
// encoded by method 3 directly, including the method ceiling. Other arms
// of the request union carry no identity for a branch registration.
func sameRegistration(a, b *Request) bool {
	x, y := &a.Bind, &b.Bind
	return a.Method == 3 && b.Method == 3 && a.Op == b.Op && a.Object == b.Object && a.Expected == b.Expected &&
		a.Parent == b.Parent && a.ParentGen == b.ParentGen && a.Receiver == b.Receiver && a.Point == b.Point &&
		x.Actor == y.Actor && x.Partition == y.Partition && x.Branch == y.Branch && x.BranchGen == y.BranchGen &&
		x.Object == y.Object && x.OwnerGen == y.OwnerGen && x.Protocol == y.Protocol && slices.Equal(x.Methods, y.Methods)
}

func (r *Resource) apply(peer Peer, q Request) (State, error) {
	j := r.j
	if err := j.check(peer, q); err != nil {
		return State{}, err
	}
	v := j.v
	if q.Expected != v.Generation && (q.Method != 7 || q.Expected != 0) {
		return State{}, ErrDenied
	}
	id := branchID(q)
	if q.Method == 7 || q.Method == 8 {
		if q.Family != Branch {
			return State{}, ErrDenied
		}
		for i := range v.History {
			a := &v.History[i]
			if a.Request.Op == q.Op && a.Peer == peer {
				id = branchID(a.Request)
				break
			}
		}
	}
	if !id.Valid() {
		return State{}, ErrDenied
	}
	index, exists := v.position(id)
	for i := range v.History {
		a := &v.History[i]
		prev := &a.Request
		if prev.Op != q.Op {
			continue
		}
		if branchID(*prev) != id {
			return State{}, ErrDenied
		}
		if prev.Method != q.Method {
			continue
		}
		if q.Method == 6 && prev.Evidence.Record != q.Evidence.Record {
			continue
		}
		if (q.Method == 3 || q.Method == 4) && prev.Point != q.Point {
			continue
		}
		if peer != a.Peer || q.Method == 3 && !sameRegistration(prev, &q) ||
			q.Method != 3 && !same(*prev, q) {
			return State{}, ErrDenied
		}
		if !exists || v.Branches[index].Closed && (q.Method == 3 || q.Method == 4) {
			return State{}, ErrDenied
		}
		return v.status(id, j.Self), nil
	}
	if q.Method != 3 && !exists {
		return State{}, ErrDenied
	}
	if q.Method == 7 {
		return v.status(id, j.Self), nil
	}
	// A local status lookup or repeated receipt never changes the journal.
	// Only take a private branch copy once a command can actually mutate it.
	var x *branchRecord
	if exists {
		v.Branches = slices.Clone(v.Branches)
		x = &v.Branches[index]
	}
	switch q.Method {
	case 3:
		if !j.allow(peer, q) || id == q.Parent {
			return State{}, ErrDenied
		}
		if q.Parent.Valid() {
			parent := v.lookup(q.Parent)
			if parent == nil || parent.Closed || parent.Generation != q.ParentGen {
				return State{}, ErrDenied
			}
			registered := false
			for _, l := range parent.Links {
				p := l.Registration
				if !l.Enabled || !r.io.Bound(p) || p.Bind.Protocol != q.Bind.Protocol {
					continue
				}
				ok := true
				for _, m := range q.Bind.Methods {
					if !slices.Contains(p.Bind.Methods, m) {
						ok = false
					}
				}
				if ok {
					registered = true
					break
				}
			}
			if !registered {
				return State{}, ErrDenied
			}
		}
		if x == nil {
			next := make([]branchRecord, len(v.Branches)+1)
			copy(next, v.Branches[:index])
			copy(next[index+1:], v.Branches[index:])
			v.Branches = next
			x = &next[index]
			*x = branchRecord{ID: id, Parent: q.Parent, Generation: q.Bind.BranchGen, ParentGen: q.ParentGen}
		} else {
			if x.Closed || x.Parent != q.Parent || x.ParentGen != q.ParentGen || x.Generation != q.Bind.BranchGen {
				return State{}, ErrDenied
			}
			for _, l := range x.Links {
				prev := l.Registration
				if prev.Point == q.Point || l.Manager != peer || prev.Receiver != q.Receiver || prev.Bind.Actor != q.Bind.Actor || prev.Bind.Partition != q.Bind.Partition || prev.Bind.Protocol != q.Bind.Protocol || !slices.Equal(prev.Bind.Methods, q.Bind.Methods) {
					return State{}, ErrDenied
				}
			}
		}
		paths, err := r.io.Register(peer, q)
		if err != nil {
			return State{}, err
		}
		receiver, point := false, false
		seen := map[Path]bool{}
		for _, p := range paths {
			if !p.valid() || seen[p] {
				return State{}, ErrDenied
			}
			seen[p] = true
			if p.Holder == q.Receiver && p.Path == Pending {
				receiver = true
			}
			if p.Holder == q.Point {
				point = true
			}
		}
		if !receiver || !point {
			return State{}, ErrDenied
		}
		x.Links = append(slices.Clone(x.Links), link{Registration: q, Manager: peer, Paths: paths})
	case 4:
		if x.Closed || q.BranchGen != x.Generation || !j.allow(peer, q) {
			return State{}, ErrDenied
		}
		x.Links = slices.Clone(x.Links)
		found := false
		for i := range x.Links {
			l := &x.Links[i]
			if l.Manager == peer && l.Registration.Point == q.Point && l.Registration.Op == q.Op && r.io.Prepared(peer, l.Registration) {
				l.Enabled = true
				found = true
			}
		}
		if !found || !j.allow(peer, q) {
			return State{}, ErrDenied
		}
	case 5, 8:
		if q.Method == 5 && q.BranchGen != x.Generation {
			return State{}, ErrDenied
		}
		for i := range v.Branches {
			child := &v.Branches[i]
			if !v.under(child, id) {
				continue
			}
			if q.Method == 8 {
				for _, l := range child.Links {
					if l.Enabled || l.Registration.Op != q.Op {
						return State{}, ErrDenied
					}
				}
			}
			child.Closed = true
		}
	case 6:
		evidence := q.Evidence
		if !x.Closed || evidence.Kind == 1 && peer != evidence.Holder || !r.io.Verify(peer, q) {
			return State{}, ErrDenied
		}
		covered := false
		for _, l := range x.Links {
			if slices.Contains(l.Paths, evidence.path()) {
				covered = true
			}
		}
		if !covered {
			return State{}, ErrDenied
		}
		for _, prior := range x.Evidence {
			if prior.Record == evidence.Record && prior.Issuer == evidence.Issuer && prior != evidence {
				return State{}, ErrDenied
			}
		}
		if !slices.Contains(x.Evidence, evidence) {
			x.Evidence = append(slices.Clone(x.Evidence), evidence)
		}
	default:
		return State{}, ErrDenied
	}
	v.History = append(slices.Clone(v.History), action{peer, q})
	return saved(j, v, v.status(id, j.Self))
}
