package migration

import (
	"cmp"
	"context"
	"crypto/sha256"
	"slices"
	"sync"

	"glenda/services/management/control"
)

// Growth keeps a new extent inaccessible until publication. Removing
// an extent first invalidates every local CPU alias, then releases the
// backing after the coordinator has received all drain receipts.
type Growth interface {
	PrepareGrowth(sequence uint64, region [4]uint64, remove bool) error
	SealGrowth(sequence uint64) error
	PublishGrowth(sequence uint64) error
}

const growthBase = 1024
const growthMax = 128

type growthState struct {
	ctx       context.Context
	publish   sync.Mutex
	mu        sync.Mutex
	items     [2 * growthMax]*moveObject // one creation and at most one deletion per range
	committed [][4]uint64                // rights zero is a retained tombstone
	staged    *moveObject
	changes   uint64
}

// A virtual address may return only after 62 drained the whole previous
// mapping and 63 published its tombstone. Backing offsets always advance,
// including across removals. A late grant can never name the replacement.
// The caller holds mu and has already checked the extent bounds.
func (g *growthState) replacement(region [4]uint64) (*moveObject, bool) {
	var previous *moveObject
	end := uint64(0)
	for j, r := range g.committed {
		if region[3] < r[3]+r[1] {
			return nil, false
		}
		end = max(end, r[0]+r[1])
		if region[0] >= r[0]+r[1] || region[0]+region[1] <= r[0] {
			continue
		}
		if r[2] != 0 || r[0] != region[0] || r[1] != region[1] {
			return nil, false
		}
		previous = g.items[j]
	}
	return previous, previous != nil || region[0] >= end
}

func (x *moveObject) expected() uint64 {
	if x.seq != 0 && !x.removal {
		return 0
	}
	return 1
}
func (s *moveSession) active() bool {
	st, e := s.thread.machine.Inspect(s.thread.op)
	return e == nil && (s.cfg.Local == 2 && st.Phase == control.Active || s.cfg.Local == 1 && st.Phase == control.Settled) && st.Generation == 2 && st.Peer == s.target
}

// Assign a new operation to each layout change. A removal is addressed
// to the original mapping's machine so its generation cannot be reset.
func (s *moveSession) growthObject(ix uint64) *moveObject {
	if s.cfg.Growth == nil || ix <= growthBase || ix > growthBase+2*growthMax {
		return nil
	}
	i := ix - growthBase - 1
	g := &s.growth
	g.mu.Lock()
	defer g.mu.Unlock()
	if x := g.items[i]; x != nil {
		return x
	}
	if g.staged != nil || !s.active() {
		return nil
	}
	x := &moveObject{op: Op{Epoch: s.source.Boot, Serial: s.cfg.base() + ix}, seq: s.mapSeq + g.changes + 1}
	if i >= growthMax {
		j := i - growthMax
		if j >= uint64(len(g.committed)) || g.committed[j][2] == 0 {
			return nil
		}
		prior := g.items[j]
		x.root, x.machine, x.region, x.removal = prior.root, prior.machine, prior.region, true
	} else {
		if i != uint64(len(g.committed)) {
			return nil
		}
		x.root = Ref{ID: s.space, Sub: ix}
		opts := Options{Family: MapFamily, Self: s.self(), Coordinator: s.source, Owner: s.source,
			Root: x.root, Generation: 0, Participants: []Peer{s.target}, Hooks: s.growthHooks(i)}
		var e error
		if x.machine, e = NewMachine(opts); e != nil {
			return nil
		}
	}
	g.items[i] = x
	return x
}

func (s *moveSession) growthHooks(i uint64) Hooks {
	g := &s.growth
	lookup := func(op Op) *moveObject {
		j := op.Serial - s.cfg.base() - growthBase - 1
		if op.Epoch != s.source.Boot || j != i && j != i+growthMax {
			return nil
		}
		return g.items[j]
	}
	return Hooks{
		Authorize: func(p Peer, q Request) bool {
			g.mu.Lock()
			defer g.mu.Unlock()
			x := lookup(q.Op)
			return x != nil && q.Expected == x.expected() && (p == s.source || p == s.target)
		},
		Admit: func(Peer, Request) bool { return s.cfg.Admit() && s.active() },
		Proof: func(_ Peer, q Request) bool {
			g.mu.Lock()
			defer g.mu.Unlock()
			x := lookup(q.Op)
			if x == nil || x.seq != s.mapSeq+g.changes+1 {
				return false
			}
			switch b := q.Body.(type) {
			case PrepareMap:
				return b.MapSeq == x.seq && b.OwnerGen == 1
			case ReportMap:
				return b.MapSeq == x.seq && b.Record == s.plan && (x.removal && b.Step == 2 || !x.removal && b.Step == 4)
			case SealMap:
				return x.removal && b.MapSeq == x.seq && b.Offset == 0 && b.Length == x.region.Length
			case PublishMap:
				return b.MapSeq == x.seq && b.Choice.Decision == control.Commit && (b.Entry == Block{}) == x.removal
			}
			return false
		},
		Prepare: func(op Op, r Mapping) error {
			g.mu.Lock()
			defer g.mu.Unlock()
			x := lookup(op)
			if x == nil || g.staged != nil || r.Backing != (Ref{ID: s.plan, Sub: x.root.Sub}) ||
				r.Start < 0x6000000 || r.Start >= 256<<20 || r.Length == 0 || r.Length > 256<<20-r.Start ||
				r.Offset >= 256<<20 || r.Length > 256<<20-r.Offset || (r.Offset|r.Start|r.Length)&4095 != 0 ||
				r.Current != 3 || r.Ceiling != 3 || r.Layout != 1 || r.Policy != 3 || r.Reserved != 0 {
				return control.ErrDenied
			}
			region := [4]uint64{r.Start, r.Length, 3, r.Offset}
			if x.removal {
				if i >= uint64(len(g.committed)) || g.committed[i] != region || x.region != r {
					return control.ErrDenied
				}
			} else {
				if i != uint64(len(g.committed)) {
					return control.ErrDenied
				}
				previous, ok := g.replacement(region)
				if !ok {
					return control.ErrDenied
				}
				x.previous = previous
			}
			if err := s.cfg.Growth.PrepareGrowth(x.seq, region, x.removal); err != nil {
				return err
			}
			x.region = r
			g.staged = x
			return nil
		},
		Fence: func(op Op, seal SealMap) error {
			g.mu.Lock()
			defer g.mu.Unlock()
			if g.staged == nil || g.staged.op != op || !g.staged.removal {
				return control.ErrDenied
			}
			return s.cfg.Growth.SealGrowth(seal.MapSeq)
		},
		Publish: func(op Op, b PublishMap) error {
			g.mu.Lock()
			defer g.mu.Unlock()
			x := g.staged
			if x == nil || x.op != op || b.MapSeq != x.seq {
				return control.ErrDenied
			}
			if err := s.cfg.Growth.PublishGrowth(x.seq); err != nil {
				return err
			}
			if x.removal {
				g.committed[i][2] = 0
			} else {
				r := x.region
				g.committed = append(g.committed, [4]uint64{r.Start, r.Length, 3, r.Offset})
			}
			g.changes++
			g.staged = nil
			return nil
		},
	}
}

func (m *Move) Grow(ctx context.Context, region [4]uint64) error {
	return m.changeMap(ctx, region, false)
}
func (m *Move) Unmap(ctx context.Context, region [4]uint64) error {
	return m.changeMap(ctx, region, true)
}

func (m *Move) changeMap(ctx context.Context, region [4]uint64, remove bool) error {
	s := m.session.Load()
	if s == nil || s.cfg.Local != 1 || s.cfg.Growth == nil || !s.active() || region[2] != 3 {
		return control.ErrDenied
	}
	g := &s.growth
	g.publish.Lock()
	defer g.publish.Unlock()
	g.mu.Lock()
	i := len(g.committed)
	if remove {
		i = -1
		for j, v := range g.committed {
			if v == region {
				i = j
				break
			}
		}
	}
	g.mu.Unlock()
	if i < 0 || i >= growthMax {
		return control.ErrDenied
	}
	ix := growthBase + uint64(i) + 1
	if remove {
		ix += growthMax
	}
	x := s.growthObject(ix)
	if x == nil {
		return control.ErrDenied
	}
	r := Mapping{region[0], region[1], Ref{ID: s.plan, Sub: x.root.Sub}, region[3], 3, 3, 1, 3, 0}
	b, err := (Record{Kind: MapKind, Owner: x.root, Generation: 1, Parts: 1, Cut: x.seq, Entries: []any{r}}).MarshalBinary()
	if err != nil {
		return err
	}
	entry := Block{Token{Slot: x.op.Serial, Generation: 1}, uint64(len(b)), sha256.Sum256(b)}
	if err = s.apply(ctx, x, 60, PrepareMap{x.seq, 1, entry}, b); err != nil {
		return err
	}
	if err = s.rpc(ctx, x, 60, nil, b); err != nil {
		return err
	}
	if remove {
		seal := SealMap{x.seq, 0, r.Length}
		if err = s.apply(ctx, x, 62, seal, nil); err != nil {
			return err
		}
		if err = s.rpc(ctx, x, 62, seal, nil); err != nil {
			return err
		}
		b, entry = nil, Block{}
	}
	commit := PublishMap{Choice{Decision: control.Commit}, x.seq, x.expected() + 1, entry}
	if err = s.apply(ctx, x, 63, commit, b); err != nil {
		return err
	}
	if err = s.rpc(ctx, x, 63, commit, b); err != nil {
		return err
	}
	return s.replayMap(ctx, x)
}

func (m *Move) MapSequence() uint64 {
	s := m.session.Load()
	if s == nil {
		return 0
	}
	g := &s.growth
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.staged != nil {
		return 0
	}
	return s.mapSeq + g.changes
}
func (m *Move) Updated(initial [][4]uint64) [][4]uint64 {
	s := m.session.Load()
	if s == nil {
		return nil
	}
	g := &s.growth
	g.mu.Lock()
	defer g.mu.Unlock()
	out := initial[:len(initial):len(initial)]
	for _, r := range g.committed {
		if r[2] != 0 {
			out = append(out, r)
		}
	}
	// Joining threads compare the layout in virtual address order. Do not
	// rearrange the operation history or the caller's initial snapshot.
	if len(out) > len(initial) {
		slices.SortFunc(out, func(a, b [4]uint64) int { return cmp.Compare(a[0], b[0]) })
	}
	return out
}

func (s *moveSession) reportGrowth(x *moveObject) {
	x.report.Do(func() {
		go func() {
			step := uint32(4)
			if x.removal {
				step = 2
			}
			if err := s.replayMap(s.growth.ctx, x); err != nil {
				s.cfg.Log("GLENDA:MOVE map replay seq=%d error=%v", x.seq, err)
				return
			}
			err := s.rpc(s.growth.ctx, x, 61, ReportMap{x.seq, step, 0, s.plan}, nil)
			if err != nil {
				s.cfg.Log("GLENDA:MOVE map report seq=%d error=%v", x.seq, err)
			}
		}()
	})
}
