package migration

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"slices"
	"sync"
	"sync/atomic"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// Plan is derived from authenticated nodes and the local checked image.
// Dependencies must close old dispatch before PrepareMove returns. CommitMove
// runs after an independently confirmed thread decision, before first release.
type Plan struct {
	From, To  Peer
	Thread    Ref
	Operation Op
	ID        ID
}
type Dependency interface {
	PrepareMove(context.Context, Plan) error
	CommitMove(context.Context, Plan) error
}

func (s *moveSession) planView() Plan {
	return Plan{s.source, s.target, s.thread.root, s.thread.op, s.plan}
}

// Move transfers one logical thread at an approved continuation.
// No source pointers, kernel objects or local stop evidence enter the plan.
type MoveConfig struct {
	Growth Growth
	// HandleCut returns the checked process-wide handle relation. It may
	// not import an application handle or reopen the referenced objects.
	HandleCut func(source, target Peer) (Digest, error)
	// Observe records this run's thread and map commands. It excludes the
	// independent membership, Port and transport setup protocols.
	Observe func(MoveCounts)
	// PrivateMode is an explicit whole-process transfer on an assignment
	// with no shared application region. Zero selects the coherent profile.
	PrivateMode uint16
	// ReplayMaps enables the delayed 60/61 diagnostic in a test cohort.
	ReplayMaps bool
	// MapSequence fixes the cut observed by a later member of this cohort.
	MapSequence func() uint64
	// PID, TID and Point identify an approved dynamic continuation. Leaving
	// the three at zero selects the registered static application's entry.
	PID, TID, Point uint64
	// Joined checks the existing mapping generation for subsequent threads.
	// Only the first member creates and publishes the coherent backing.
	Joined                          func(pid uint64, regions [][4]uint64) bool
	Dependency                      Dependency
	Faults                          bool
	Local                           uint64
	Platform                        Platform
	Profile                         [8]uint64
	App                             [16]byte
	Build, CPU                      [32]byte
	Log                             func(string, ...any)
	Admit                           func() bool
	ManagerEpoch, AllocGen, JoinGen uint64
}
type Network interface {
	Association(uint64) *portal.Association
}
type Move struct {
	cfg     MoveConfig
	network Network
	session atomic.Pointer[moveSession]
}
type moveSession struct {
	progress chan struct{}
	counts   *moveCounters
	growth   growthState
	mapSeq   uint64
	*Move
	source, target     Peer
	image, space, plan ID
	cpu                Digest
	thread             *moveObject
	regions            []*moveObject
	verified           atomic.Bool
	discarded          [80]atomic.Uint64
	releaseLost        atomic.Bool
	witness            [3]uint64
}

// Allocate counters only for an explicitly measured move. Command replies
// can arrive concurrently with preparation and acknowledgement work.
type moveCounters struct {
	methods                   [64]atomic.Uint64
	controlBytes, transferred atomic.Uint64
}
type moveObject struct {
	seq      uint64
	removal  bool
	previous *moveObject
	copy     privateCopy
	report   sync.Once
	contents moveBlock
	machine  *Machine
	root     Ref
	op       Op
	region   Mapping
}
type moveBlock struct {
	rx               sync.Mutex
	receiver, sender *portal.Association
	sent, received   Block
	sealed           []byte
}

const moveBase = uint64(1) << 58

func (c MoveConfig) base() uint64 {
	if c.Point == 0x1f020 && c.PID == 2 && c.TID == 2 {
		return moveBase
	}
	return moveBase + 2048*c.TID
}

func NewMove(c MoveConfig) (*Move, error) {
	if c.PID == 0 && c.TID == 0 && c.Point == 0 {
		c.PID, c.TID, c.Point = 2, 2, 0x1f020
	}
	if c.PID == 0 || c.TID == 0 || c.TID > 64 || c.Point == 0 {
		return nil, ErrInvalid
	}
	if c.PrivateMode != 0 && (c.PrivateMode > 3 || c.PID != 2 || c.TID != 2 || c.Point != 0x1f020 ||
		c.Joined != nil || c.Growth != nil || c.MapSequence != nil || c.ReplayMaps) {
		return nil, ErrInvalid
	}
	if c.Local != 1 && c.Local != 2 || c.Platform == nil || c.Admit == nil || c.Build == ([32]byte{}) || c.App == ([16]byte{}) || c.Profile[0] == 0 || c.Profile[2] > 65536 {
		return nil, ErrInvalid
	}
	if c.Log == nil {
		c.Log = func(string, ...any) {}
	}
	if c.AllocGen == 0 {
		c.AllocGen = 1
	}
	if c.JoinGen == 0 {
		c.JoinGen = 1
	}
	return &Move{cfg: c}, nil
}
func (m *Move) Attach(n Network)          { m.network = n }
func (m *Move) link() *portal.Association { return m.network.Association(3 - m.cfg.Local) }
func (s *moveSession) self() Peer {
	if s.cfg.Local == 1 {
		return s.source
	}
	return s.target
}
func (s *moveSession) remote() Peer {
	if s.cfg.Local == 1 {
		return s.target
	}
	return s.source
}
func (s *moveSession) live(a *portal.Association) bool {
	return a != nil && !a.RecoveryOnly() && Peer(a.Peer()) == s.remote() && Peer(a.Self()) == s.self()
}
func planID(b []byte) ID {
	d := sha256.Sum256(b)
	return ID{Issuer: le.Uint64(d[:]), Serial: le.Uint64(d[8:])}
}
func (m *Move) prepare(a *portal.Association) (*moveSession, error) {
	c := m.cfg
	s := &moveSession{Move: m, source: Peer(a.Self()), target: Peer(a.Peer())}
	if c.Local == 2 {
		s.source, s.target = s.target, s.source
	}
	if !s.live(a) || !s.source.Valid() || !s.target.Valid() || s.source.Node != 1 || s.target.Node != 2 || c.ManagerEpoch != 0 && c.ManagerEpoch != s.source.Boot {
		return nil, control.ErrDenied
	}
	s.mapSeq = 1
	if c.MapSequence != nil {
		s.mapSeq = c.MapSequence()
		if s.mapSeq == 0 {
			return nil, control.ErrAgain
		}
	}
	regs, err := c.Platform.Regions(c.PID)
	if err != nil {
		return nil, err
	}
	if len(regs) == 0 || len(regs) > 1024 {
		return nil, ErrInvalid
	}
	regs = slices.Clone(regs)
	slices.SortFunc(regs, func(a, b [4]uint64) int {
		if a[0] < b[0] {
			return -1
		}
		if a[0] == b[0] {
			return 0
		}
		return 1
	})
	profile, _ := binary.Append(nil, le, c.Profile)
	s.cpu = sha256.Sum256(append(profile, c.CPU[:]...))
	s.image = planID(append(c.App[:], c.Build[:]...))
	s.space = planID(le.AppendUint64(append(c.App[:], []byte("space")...), c.PID))
	plan, _ := binary.Append(nil, le, struct {
		Source, Target Peer
		Image, Space   ID
		CPU            Digest
		Alloc, Join    uint64
	}{s.source, s.target, s.image, s.space, s.cpu, c.AllocGen, c.JoinGen})
	plan, _ = binary.Append(plan, le, [3]uint64{c.PID, c.TID, c.Point})
	plan, _ = binary.Append(plan, le, regs)
	if c.HandleCut != nil {
		seal, err := c.HandleCut(s.source, s.target)
		if err != nil {
			return nil, err
		}
		if seal == (Digest{}) {
			return nil, control.ErrDenied
		}
		plan = append(append(plan, "handle-cut-v1"...), seal[:]...)
	}
	if c.PrivateMode != 0 {
		plan = le.AppendUint16(append(plan, "private-v1"...), c.PrivateMode)
	}
	if s.mapSeq != 1 {
		plan = le.AppendUint64(plan, s.mapSeq)
	}
	s.plan = planID(plan)
	for i, r := range regs {
		va, n, f, off := r[0], r[1], r[2], r[3]
		if va == 0 || !validRange(va, n) || (va|n|off)&4095 != 0 || f != 1 && f != 3 || off >= 256<<20 || n > 256<<20-off || i > 0 && regs[i-1][0]+regs[i-1][1] > va {
			return nil, ErrInvalid
		}
		for _, prev := range regs[:i] {
			if off < prev[3]+prev[1] && prev[3] < off+n {
				return nil, ErrInvalid
			}
		}
		ix := uint64(i) + 1
		x := &moveObject{root: Ref{ID: s.space, Sub: ix}, op: Op{Epoch: s.source.Boot, Serial: c.base() + ix}, region: Mapping{va, n, Ref{ID: s.plan, Sub: ix}, off, uint32(f), uint32(f), 1, 3, 0}}
		if c.PrivateMode != 0 {
			if f != 3 {
				return nil, control.ErrDenied
			}
			x.region.Policy = 2
		}
		x.machine, err = s.newMachine(x, MapFamily)
		if err != nil {
			return nil, err
		}
		s.regions = append(s.regions, x)
	}
	if c.Joined != nil && !c.Joined(c.PID, regs) || c.MapSequence != nil && s.mapSeq != c.MapSequence() {
		return nil, control.ErrDenied
	}
	x := &moveObject{root: Ref{ID: s.image, Sub: c.TID}, op: Op{Epoch: s.source.Boot, Serial: c.base()}}
	x.machine, err = s.newMachine(x, ThreadFamily)
	if err != nil {
		return nil, err
	}
	s.thread = x
	return s, nil
}
func (s *moveSession) prepareThread() PrepareThread {
	return PrepareThread{1, s.source, s.target, s.space, 1, s.mapSeq, s.plan}
}
func (s *moveSession) mapsReady() bool {
	if s.cfg.Joined != nil {
		return true
	}
	for _, r := range s.regions {
		if s.cfg.PrivateMode != 0 && r.copy.receipt.Load() == nil {
			return false
		}
		st, e := r.machine.Inspect(r.op)
		if e != nil || s.cfg.Local == 1 && st.Phase != control.Active || s.cfg.Local == 2 && st.Phase != control.Prepared {
			return false
		}
	}
	return true
}
func (s *moveSession) check(t Thread) bool {
	if t.Reason != 1 || t.Point != 1 || t.Context.PC != s.cfg.Point || t.Context.SP%8 != 0 {
		return false
	}
	stack, tls := false, s.cfg.base() == moveBase
	for _, x := range s.regions {
		r := x.region
		if r.Current != 3 {
			continue
		}
		stack = stack || t.Context.SP > r.Start && t.Context.SP <= r.Start+r.Length
		tls = tls || t.Context.TLS0 >= r.Start && t.Context.TLS0 < r.Start+r.Length
	}
	return stack && tls
}
func (s *moveSession) newMachine(x *moveObject, f uint32) (*Machine, error) {
	c := s.cfg
	p := c.Platform
	h := Hooks{
		Authorize: func(sender Peer, q Request) bool {
			return (sender == s.source || sender == s.target) && q.Op == x.op && q.Expected == 1
		},
		Admit: func(Peer, Request) bool { return c.Admit() },
		Proof: func(_ Peer, q Request) bool {
			switch v := q.Body.(type) {
			case PrepareThread:
				return v == s.prepareThread()
			case StageThread:
				return s.mapsReady()
			case DecideThread:
				return v.Choice.Decision == control.Commit && (c.Local == 1 || s.verified.Load()) && s.mapsReady()
			case ReportMap:
				if c.PrivateMode != 0 {
					record := x.copy.receipt.Load()
					return v.Step == 1 && record != nil && v.Record == *record
				}
				return v.Step == 1 && v.Record == s.plan
			case PrepareMap:
				return v.OwnerGen == 1 && v.MapSeq == 1
			case ReportThread:
				return s.mapsReady()
			}
			return false
		},
		Reserve: func(Op, PrepareThread) error { return nil },
		Stop: func(Op) (Thread, StopWitness, error) {
			b, w, e := p.Stop(c.PID, c.TID)
			if e != nil {
				return Thread{}, StopWitness{}, e
			}
			var ctx Context
			if len(b) != 352+int(c.Profile[2]) {
				return Thread{}, StopWitness{}, ErrInvalid
			}
			if _, e = binary.Decode(b, le, &ctx); e != nil {
				return Thread{}, StopWitness{}, e
			}
			s.witness = w
			return Thread{ThreadPrefix{s.image, 1, s.space, c.Build, s.cpu, 1, 1, 0, ctx}, slices.Clone(b[352:])}, StopWitness{w[0], w[1], w[2]}, nil
		},
		Install: func(_ Op, t Thread) (StopWitness, error) {
			b, e := binary.Append(nil, le, t.Context)
			if e != nil {
				return StopWitness{}, e
			}
			w, e := p.Install(c.PID, c.TID, append(b, t.Extension...))
			if e == nil {
				s.witness = w
			}
			return StopWitness{w[0], w[1], w[2]}, e
		},
		Ready: func(_ Op, g uint64, w StopWitness) bool {
			return g == 2 && w.Valid() && s.mapsReady() && (c.Local == 1 || s.verified.Load())
		},
		Resume: func(op Op, g uint64) error {
			if err := p.Resume(c.PID, c.TID, g, s.witness); err != nil {
				return err
			}
			if c.Faults && s.releaseLost.CompareAndSwap(false, true) {
				c.Log("GLENDA:MOVE UNKNOWN node=%d method=0522 op=%d:%d generation=%d", c.Local, op.Epoch, op.Serial, g)
				return control.ErrAgain
			}
			return nil
		},
		InspectStart: func(op Op, g uint64) (bool, bool) {
			started, known := p.InspectStart(c.PID, c.TID, g)
			c.Log("GLENDA:MOVE inspect-start node=%d op=%d:%d generation=%d known=%t started=%t", c.Local, op.Epoch, op.Serial, g, known, started)
			return started, known
		},
		Retire: func(Op, uint64) error { return p.Retire(c.PID, c.TID, s.witness) },
		Prepare: func(_ Op, r Mapping) error {
			if r != x.region {
				return control.ErrDenied
			}
			state, e := s.thread.machine.Inspect(s.thread.op)
			if e != nil || c.Local == 1 && state.Phase != control.Draining || c.Local == 2 && state.Phase != control.Prepared {
				return control.ErrAgain
			}
			if err := p.Bind(c.PID, r.Start, r.Length, uint64(r.Current), r.Offset, s.source.Boot, c.AllocGen, c.JoinGen, c.Local); err != nil {
				return err
			}
			if c.PrivateMode != 0 {
				x.copy.bound.Store(true)
			}
			return nil
		},
	}
	return NewMachine(Options{Family: f, Self: s.self(), Coordinator: s.source, Owner: s.source, Root: x.root, Generation: 1, Participants: []Peer{s.target}, Target: Target{s.image, s.space, 1, c.Profile[0], c.Profile[1], c.Profile[2], c.Build, s.cpu, s.check}, Hooks: h})
}
