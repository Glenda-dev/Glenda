package migration

import (
	"context"
	"crypto/sha256"
	"time"

	"glenda/services/management/control"
)

// MoveCounts counts outgoing CONTROL requests including repeated commands
// and the successfully staged GMG1 records. Transport framing for BULK,
// journal writes and other services are outside these counters.
type MoveCounts struct {
	Commands, CommandBytes, RecordBytes uint64
	Methods                             [64]uint64
}

// Run is called once per prepared application, on A when notified of the
// registered point and on B with a fresh, never-released stopped thread.
// A closed peer or a timeout cannot be converted into a commit or abort.
func (m *Move) Run(ctx context.Context) error {
	if m.network == nil {
		return ErrInvalid
	}
	var s *moveSession
	err := retry(ctx, func() error {
		a := m.link()
		if a == nil || !m.cfg.Admit() {
			return control.ErrAgain
		}
		var e error
		s, e = m.prepare(a)
		return e
	})
	if err != nil {
		return err
	}
	s.growth.ctx = ctx
	s.progress = make(chan struct{}, 1)
	if m.cfg.Observe != nil {
		s.counts = new(moveCounters)
	}
	if !m.session.CompareAndSwap(nil, s) {
		return control.ErrDenied
	}
	if report := m.cfg.Observe; report != nil {
		defer func() {
			data := MoveCounts{CommandBytes: s.counts.controlBytes.Load(), RecordBytes: s.counts.transferred.Load()}
			for i := range data.Methods {
				data.Methods[i] = s.counts.methods[i].Load()
				data.Commands += data.Methods[i]
			}
			report(data)
		}()
	}
	m.cfg.Log("GLENDA:MOVE prepared node=%d sourceBoot=%d targetBoot=%d regions=%d", m.cfg.Local, s.source.Boot, s.target.Boot, len(s.regions))
	if m.cfg.Local == 1 {
		return s.runSource(ctx)
	}
	return s.runTarget(ctx)
}
func (s *moveSession) apply(ctx context.Context, x *moveObject, n uint32, v any, b []byte) error {
	return s.await(ctx, func() error { _, e := x.machine.Apply(s.source, x.request(n, v), b); return e })
}
func (s *moveSession) runSource(ctx context.Context) error {
	t := s.thread
	prep := s.prepareThread()
	if err := s.apply(ctx, t, 50, prep, nil); err != nil {
		return err
	}
	if err := s.rpc(ctx, t, 50, prep, nil); err != nil {
		return err
	}
	start := time.Now()
	var data []byte
	if err := s.await(ctx, func() error { var e error; data, e = t.machine.Freeze(t.op); return e }); err != nil {
		return err
	}
	sum := sha256.Sum256(data)
	s.cfg.Log("GLENDA:MOVE stopped node=1 runGen=1 context=%d bytes", len(data))
	var shared uint64
	for _, r := range s.regions {
		if s.cfg.Joined != nil {
			break
		}
		b, e := (Record{Kind: MapKind, Owner: r.root, Generation: 1, Parts: 1, Cut: 1, Entries: []any{r.region}}).MarshalBinary()
		if e != nil {
			return e
		}
		// Local admission uses the verified in-memory record, not a peer grant.
		rec := PrepareMap{1, 1, Block{Token{Slot: r.op.Serial, Generation: 1}, uint64(len(b)), sha256.Sum256(b)}}
		if e = s.apply(ctx, r, 60, rec, b); e != nil {
			return e
		}
		if e = s.rpc(ctx, r, 60, nil, b); e != nil {
			return e
		}
		if s.cfg.PrivateMode != 0 {
			if _, e = s.copyRegion(ctx, r); e != nil {
				return e
			}
		}
		shared += r.region.Length
	}
	if err := s.await(ctx, func() error {
		if !s.mapsReady() {
			return control.ErrAgain
		}
		return nil
	}); err != nil {
		return err
	}
	if s.cfg.PrivateMode != 0 {
		s.cfg.Log("GLENDA:MOVE private copied bytes=%d entries=%d mode=%d", shared, len(s.regions), s.cfg.PrivateMode)
	} else {
		s.cfg.Log("GLENDA:MOVE mappings joined bytes=%d entries=%d", shared, len(s.regions))
	}
	if err := s.apply(ctx, t, 52, ReportThread{1, 0, s.mapSeq, sum}, nil); err != nil {
		return err
	}
	if err := s.rpc(ctx, t, 51, nil, data); err != nil {
		return err
	}
	if dep := s.cfg.Dependency; dep != nil {
		if e := dep.PrepareMove(ctx, s.planView()); e != nil {
			return e
		}
	}
	d := DecideThread{Choice{Decision: control.Commit}, 2, sum}
	if err := s.apply(ctx, t, 53, d, nil); err != nil {
		return err
	}
	s.cfg.Log("GLENDA:MOVE decided runGen=2 owner=2")
	if err := s.rpc(ctx, t, 53, d, nil); err != nil {
		return err
	}
	if dep := s.cfg.Dependency; dep != nil {
		if e := dep.CommitMove(ctx, s.planView()); e != nil {
			return e
		}
	}
	if err := s.await(ctx, func() error {
		st, e := s.send(ctx, t, 7, nil, nil)
		if e != nil {
			return e
		}
		if st.Phase != control.Active || st.Generation != 2 || st.Peer != s.target {
			return control.ErrAgain
		}
		_, e = t.machine.Activate(t.op)
		return e
	}); err != nil {
		return err
	}
	s.cfg.Log("GLENDA:MOVE source retired without exit elapsed_ns=%d", time.Since(start).Nanoseconds())
	return nil
}
func (s *moveSession) runTarget(ctx context.Context) error {
	for _, r := range s.regions {
		if s.cfg.Joined != nil {
			break
		}
		if err := s.await(ctx, func() error {
			st, e := r.machine.Inspect(r.op)
			if e != nil {
				return e
			}
			if st.Phase != control.Prepared {
				return control.ErrDenied
			}
			return nil
		}); err != nil {
			return err
		}
		record := s.plan
		if s.cfg.PrivateMode != 0 {
			var err error
			if record, err = s.copyRegion(ctx, r); err != nil {
				return err
			}
		}
		if err := s.rpc(ctx, r, 61, ReportMap{1, 1, 0, record}, nil); err != nil {
			return err
		}
	}
	t := s.thread
	var sum Digest
	if err := s.await(ctx, func() error {
		m := t.machine
		if !m.mu.TryLock() {
			return control.ErrAgain
		}
		defer m.mu.Unlock()
		a := m.entries[t.op]
		if a == nil || a.state.Phase != control.Draining || !a.witness.Valid() {
			return control.ErrAgain
		}
		sum = a.digest
		return nil
	}); err != nil {
		return err
	}
	s.cfg.Log("GLENDA:MOVE staged stopped node=2")
	if err := s.rpc(ctx, t, 52, ReportThread{2, 0, s.mapSeq, sum}, nil); err != nil {
		return err
	}
	if dep := s.cfg.Dependency; dep != nil {
		if e := dep.PrepareMove(ctx, s.planView()); e != nil {
			return e
		}
	}
	// Verify the coordinator independently of a 53 notification. A missing
	// reply never authorizes first release, even after successful staging.
	if err := s.await(ctx, func() error {
		st, e := s.send(ctx, t, 7, nil, nil)
		if e != nil {
			return e
		}
		if st.Phase != control.Decided {
			return control.ErrAgain
		}
		if st.Generation != 2 || st.Peer != s.target {
			return control.ErrDenied
		}
		s.verified.Store(true)
		return nil
	}); err != nil {
		return err
	}
	if err := s.await(ctx, func() error {
		st, e := t.machine.Inspect(t.op)
		if e != nil {
			return e
		}
		if st.Phase != control.Decided {
			return control.ErrAgain
		}
		return nil
	}); err != nil {
		return err
	}
	if dep := s.cfg.Dependency; dep != nil {
		if e := dep.CommitMove(ctx, s.planView()); e != nil {
			return e
		}
	}
	if err := s.await(ctx, func() error { _, e := t.machine.Activate(t.op); return e }); err != nil {
		return err
	}
	s.cfg.Log("GLENDA:MOVE activated node=2 runGen=2")
	return nil
}
