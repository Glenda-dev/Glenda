package control

import (
	"slices"
)

const End = ^uint64(0)

type receipt struct {
	Peer   Peer
	Report Request
}
type gateState struct {
	Census        []CensusVersion
	Source        Peer
	Gate, Version uint64
	Op            Op
	Rows          []Blocker
	Expected      []receipt
	Shutdown      bool
}

// Gate is per responsible service. A's system gate additionally has the
// immutable expected participant set, including remote authorities.
type Gate struct{ j *journal[gateState] }

func OpenGate(l Local, system Ref, source Peer, expected []Peer) (*Gate, error) {
	if !source.Valid() {
		return nil, ErrInvalid
	}
	v := gateState{Source: source, Version: 1}
	for _, p := range expected {
		if !p.Valid() || slices.IndexFunc(v.Expected, func(x receipt) bool { return x.Peer == p }) >= 0 {
			return nil, ErrInvalid
		}
		v.Expected = append(v.Expected, receipt{Peer: p})
	}
	j, err := open(l, "gate", system, v)
	if err != nil {
		return nil, err
	}
	if j.v.Source != source {
		return nil, ErrDenied
	}
	// A caller reopening an in-progress gate can rely on the recorded
	// participants. An explicit deployment must match that entire set,
	// including each boot, even when a shutdown receipt already exists.
	if expected != nil {
		if len(j.v.Expected) != len(expected) {
			return nil, ErrDenied
		}
		for _, r := range j.v.Expected {
			if !slices.Contains(expected, r.Peer) {
				return nil, ErrDenied
			}
		}
	}
	return &Gate{j}, nil
}

// Track must precede granting even an inactive permission. Publication checks
// CanActivate again under the same owner loop, serialized with method 40.
func (g *Gate) Track(b Blocker) error {
	j := g.j
	v := j.v
	if !b.valid() || v.Gate != 0 || v.Version == End {
		return ErrDenied
	}
	if slices.Contains(v.Rows, b) {
		return nil
	}
	v.Rows = append(slices.Clone(v.Rows), b)
	v.Version++
	return j.save(v)
}
func (g *Gate) CanActivate(b Blocker) bool {
	return !g.j.failed && g.j.v.Gate == 0 && slices.Contains(g.j.v.Rows, b)
}

// Release is local only. The responsible service must verify the exact
// completion record, never an elapsed timeout or a peer disappearing.
func (g *Gate) Release(b Blocker, verify func(Blocker) bool) error {
	j := g.j
	v := j.v
	i := slices.Index(v.Rows, b)
	if i < 0 || verify == nil || !verify(b) || v.Version == End || v.Shutdown {
		return ErrDenied
	}
	v.Rows = slices.Delete(slices.Clone(v.Rows), i, i+1)
	v.Version++
	return j.save(v)
}

func (g *Gate) Receipt() (Request, error) {
	v := g.j.v
	if g.j.failed || v.Gate == 0 {
		return Request{}, ErrDenied
	}
	return Request{Method: 41, Object: g.j.root, Op: v.Op, Expected: v.Source.Boot, Source: v.Source, Gate: v.Gate, Version: v.Version, Pending: uint64(len(v.Rows)), Digest: BlockerDigest(v.Rows)}, nil
}
func (g *Gate) status() State {
	v := g.j.v
	pending := uint64(len(v.Rows))
	for _, r := range v.Expected {
		if r.Report.Method == 0 {
			pending++
		} else {
			if End-pending < r.Report.Pending {
				pending = End
				break
			}
			pending += r.Report.Pending
		}
	}
	if v.Shutdown {
		return State{Settled, Clear, v.Gate, v.Source, 0}
	}
	return State{Draining, Participants, v.Gate, v.Source, pending}
}
func (g *Gate) Handle(peer Peer, q Request) ([]byte, error) {
	j := g.j
	if err := j.check(peer, q); err != nil {
		return nil, err
	}
	v := j.v
	if q.Method == 40 {
		if peer != v.Source || q.Source != v.Source {
			return nil, ErrDenied
		}
		if v.Gate == 0 {
			if v.Version == End {
				return nil, ErrDenied
			}
			v.Gate = q.Gate
			v.Op = q.Op
			v.Version++
			if err := j.save(v); err != nil {
				return nil, err
			}
		} else if q.Op != v.Op || q.Gate != v.Gate {
			return nil, ErrDenied
		}
		return g.status().Bytes(), nil
	}
	if v.Gate == 0 || q.Op != v.Op || q.Expected != 0 && q.Expected != v.Source.Boot {
		return nil, ErrDenied
	}
	switch q.Method {
	case 7:
		if q.Family != Evacuation {
			return nil, ErrDenied
		}
		return g.status().Bytes(), nil
	case 41:
		if j.Self != v.Source || q.Source != v.Source || q.Gate != v.Gate {
			return nil, ErrDenied
		}
		v.Expected = slices.Clone(v.Expected)
		for i := range v.Expected {
			p := &v.Expected[i]
			if p.Peer != peer {
				continue
			}
			if same(p.Report, q) {
				return g.status().Bytes(), nil
			}
			if q.Version <= p.Report.Version || v.Shutdown {
				return nil, ErrDenied
			}
			p.Report = q
			if err := j.save(v); err != nil {
				return nil, err
			}
			return g.status().Bytes(), nil
		}
		return nil, ErrDenied
	case 42:
		if peer != v.Source || q.Start > uint64(len(v.Rows)) {
			return nil, ErrDenied
		}
		end := min(q.Start+uint64(q.Limit), uint64(len(v.Rows)))
		out := Page{v.Version, end, v.Rows[q.Start:end]}
		if end == uint64(len(v.Rows)) {
			out.Next = End
		}
		return out.Bytes(), nil
	}
	return nil, ErrDenied
}

// Inspector performs fresh authenticated exchanges. Confirm asks the exact
// serving instance again after the last page; replaying a stored 41 does not
// count. Complete verifies the deployed service census including explicit
// absence evidence, all local gates, and a surviving majority or transfer.
type Inspector interface {
	Page(Peer, Request) (Page, error)
	Confirm(Peer, Request) (Request, error)
	Complete(source Peer, gate uint64, expected []Peer) bool
}

// Review verifies every expected 41, all current 42 pages and an independent
// final confirmation. A lost exchange leaves the gate shut, restartable.
func (g *Gate) Review(i Inspector) error {
	j := g.j
	v := j.v
	if j.failed {
		return ErrDisk
	}
	if v.Shutdown {
		return nil
	}
	if i == nil || v.Source != j.Self || v.Gate == 0 || len(v.Expected) == 0 || len(v.Rows) != 0 {
		return ErrAgain
	}
	peers := make([]Peer, 0, len(v.Expected))
	for _, r := range v.Expected {
		report := r.Report
		if report.Method != 41 {
			return ErrAgain
		}
		peers = append(peers, r.Peer)
		q := Request{Method: 42, Object: j.root, Op: v.Op, Expected: v.Source.Boot, Limit: 1024}
		var rows []Blocker
		seen := map[Blocker]bool{}
		for {
			p, err := i.Page(r.Peer, q)
			if err != nil {
				return err
			}
			if p.Version != report.Version || len(p.Blockers) > int(q.Limit) {
				return ErrAgain
			}
			for _, b := range p.Blockers {
				if !b.valid() || seen[b] {
					return ErrDenied
				}
				seen[b] = true
				rows = append(rows, b)
			}
			if uint64(len(rows)) > report.Pending {
				return ErrDenied
			}
			if p.Next == End {
				break
			}
			if len(p.Blockers) == 0 || p.Next != uint64(len(rows)) {
				return ErrDenied
			}
			q.Start = p.Next
		}
		if report.Pending != uint64(len(rows)) || report.Digest != BlockerDigest(rows) || len(rows) != 0 {
			return ErrAgain
		}
	}
	for _, r := range v.Expected {
		final, err := i.Confirm(r.Peer, r.Report)
		if err != nil {
			return err
		}
		if !same(final, r.Report) {
			return ErrAgain
		}
	}
	if !i.Complete(v.Source, v.Gate, peers) {
		return ErrAgain
	}
	v.Shutdown = true
	return j.save(v)
}
func (g *Gate) CanShutdown() bool { return !g.j.failed && g.j.v.Shutdown && g.j.v.Source == g.j.Self }

// CensusVersion identifies one service inventory under a closed gate.
type CensusVersion struct {
	Name    string
	Version uint64
	Digest  Digest
}

// Census combines independently verified local service inventories. The
// caller must hold the admission barrier and supply the complete deployed
// service set, including affirmative absence records. An empty or changed
// census cannot silently replace an older result.
func (g *Gate) Census(versions []CensusVersion, rows []Blocker) error {
	v := g.j.v
	if g.j.failed {
		return ErrDisk
	}
	if v.Gate == 0 || len(versions) == 0 || len(v.Census) != 0 && len(v.Census) != len(versions) {
		return ErrDenied
	}
	changed := len(v.Census) == 0
	for i, r := range versions {
		if r.Version == 0 || r.Name == "" || i > 0 && versions[i-1].Name >= r.Name {
			return ErrDenied
		}
		if len(v.Census) > 0 {
			prev := v.Census[i]
			if r.Name != prev.Name || r.Version < prev.Version || r.Version == prev.Version && r.Digest != prev.Digest {
				return ErrDenied
			}
			changed = changed || prev != r
		}
	}
	sorted := slices.Clone(rows)
	slices.SortFunc(sorted, compareBlock)
	for i, r := range sorted {
		if !r.valid() || i > 0 && r == sorted[i-1] {
			return ErrDenied
		}
	}
	if !changed {
		if !slices.Equal(v.Rows, sorted) {
			return ErrDenied
		}
		return nil
	}
	if v.Shutdown || v.Version == End {
		return ErrDenied
	}
	v.Version++
	v.Rows, v.Census = sorted, slices.Clone(versions)
	return g.j.save(v)
}
