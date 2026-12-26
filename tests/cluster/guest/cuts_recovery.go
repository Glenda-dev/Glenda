//go:build glenda

package main

import (
	"bytes"
	"fmt"

	c "glenda/services/management/control"
)

// One independent journal and disk sector per (operation, side of Save).
// All three machines are stopped together. The old boot's local state and
// RPC replies are unavailable to the new service instances.
func (x *controlCuts) recover() error {
	for i, s := range x.cases {
		var state c.State
		var err error
		if x.self == 3 {
			state, err = s.checkVolume()
		} else {
			state, err = s.checkOwner()
		}
		if err != nil {
			return fmt.Errorf("recover case %d node=%d state=%v: %w", i, x.self, state, err)
		}
		logf("GLENDA:CUTS replay id=%d point=%s persisted=%t op=%d:%d phase=%d generation=%d serving=false",
			x.self, cutNames[i/2], i%2 == 1, s.op.Epoch, s.op.Serial, state.Phase, state.Generation)
	}
	logf("GLENDA:CUTS recovered id=%d old=%d boot=%d old_authority=denied cases=%d",
		x.self, x.initial[x.self].Boot, x.peers[x.self].Boot, len(x.cases))
	return nil
}

func (s *cutCase) checkOwner() (c.State, error) {
	x := s.x
	st, err := s.owner.Inspect(s.op)
	if err != nil {
		return st, err
	}
	if s.owner.Serving(7) || s.owner.Serving(8) {
		return st, c.ErrDenied
	}
	var phase uint32
	if x.self == 1 {
		for _, choice := range []uint32{c.Commit, c.Abort} {
			if _, err = s.owner.Decide(s.op, choice); err != c.ErrDenied {
				return st, c.ErrDenied
			}
		}
		switch {
		case s.i < 2:
			phase = c.Draining // A has stopped, B's 22 reply is unknown.
		case s.i < 5:
			phase = c.Prepared
		case s.i < 15:
			phase = c.Decided
		default:
			phase = c.Settled
		}
	} else {
		if _, err = s.owner.Activate(s.op); err != c.ErrDenied {
			return st, c.ErrDenied
		}
		switch {
		case s.i == 0:
			phase = c.Preparing
		case s.i < 7 || s.i/2 == 4:
			// A actually sends 23 to storage before sending it to B.
			phase = c.Prepared
		case s.i < 13:
			phase = c.Decided
		default:
			phase = c.Active
		}
	}
	want := x.initial[1]
	generation := uint64(7)
	if phase == c.Decided || phase == c.Settled || phase == c.Active {
		want, generation = x.initial[2], 8
	}
	if st.Phase != phase || st.Peer != want || st.Generation != generation {
		return st, c.ErrInvalid
	}
	return st, nil
}

func (s *cutCase) recordWithWriter() []byte {
	data := s.record()
	data[32] = 42
	return data
}

func (s *cutCase) checkDisk(want []byte) error {
	data := make([]byte, 512)
	n, err := s.x.disk.ReadAt(data, int64(31<<20)+int64(s.i*512))
	if err != nil || n != len(data) || !bytes.Equal(data, want) {
		return c.ErrDisk
	}
	return nil
}

func (s *cutCase) checkVolume() (c.State, error) {
	current, err := s.volume.Current()
	if err != nil {
		return c.State{}, err
	}
	// Before 22 completes, C has no seal record. At the first 30 cut the
	// drain record is durable but NoWriter is not. The final 31 cut can
	// have a stable grant without the first write ever reaching the disk.
	want := s.initial()
	phase := uint32(c.Draining)
	if s.i >= 3 {
		want.Op, want.Writer, want.Generation = s.op, c.Peer{}, 41
		phase = c.NoWriter
	}
	if s.i >= 11 {
		want.Writer, want.Generation, want.MountGen = s.x.initial[2], 42, 8
		phase = c.Active
	}
	st, decision, err := s.volume.Inspect(s.op)
	if s.i < 2 {
		if err != c.ErrDenied {
			return st, c.ErrInvalid
		}
		// There is no matching operation. Report the initial grant as
		// historical only and do not manufacture a transition phase.
		st = c.State{Generation: current.Generation, Peer: current.Writer}
		phase = 0
	} else if err != nil {
		return st, err
	}
	decided := s.i/2 == 3 || s.i >= 9
	if current != want || st.Peer != want.Writer || st.Generation != want.Generation ||
		st.Phase != phase || decision != 0 && decision != c.Commit || (decision == c.Commit) != decided {
		return st, c.ErrInvalid
	}
	for _, attempted := range []c.Session{s.initial(), current} {
		if _, err = s.volume.Begin(attempted); err != c.ErrDenied {
			return st, c.ErrDenied
		}
		if attempted.Writer.Valid() {
			attempted.Writer = s.x.peers[attempted.Writer.Node]
			if _, err = s.volume.Begin(attempted); err != c.ErrDenied {
				return st, c.ErrDenied
			}
		}
	}
	data := s.record()
	if s.i < 2 {
		clear(data)
	} else if s.i >= 12 {
		data = s.recordWithWriter()
	}
	return st, s.checkDisk(data)
}
