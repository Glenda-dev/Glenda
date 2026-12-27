package migration

import (
	"glenda/services/management/control"
)

func (m *Machine) applyMap(a *activity, p Peer, q Request, data []byte) error {
	c := m.cfg
	switch v := q.Body.(type) {
	case PrepareMap:
		if v.MapSeq < m.mapSeq || m.fenced && v.MapSeq <= m.mapSeq {
			return control.ErrDenied
		}
		item, err := q.Mapping(data)
		if err != nil {
			return err
		}
		a.replica = le.Uint64(data[32:]) == a.expected
		if !a.replica && v.MapSeq <= m.mapSeq || a.replica && (m.fenced || m.published.Length != 0 && item != m.published) {
			return control.ErrDenied
		}
		if c.Hooks.Prepare == nil {
			return control.ErrAgain
		}
		if err = c.Hooks.Prepare(q.Op, item); err != nil {
			return err
		}
		a.mapping = item
		a.mapSeq = v.MapSeq
		a.proofs = make(map[Peer]uint32)
		a.state.Phase = control.Prepared
	case ReportMap:
		if v.MapSeq != a.mapSeq || v.Step == 1 && (!a.replica || a.fenced || m.fenced) || v.Step == 2 && !a.fenced || a.proofs[p]&8 != 0 {
			return control.ErrDenied
		}
		a.proofs[p] |= 1 << v.Step
		a.state.Progress++
		if v.Step == 1 && a.expected != 0 && !a.fenced {
			done := true
			for _, peer := range c.Participants {
				done = done && a.proofs[peer]&2 != 0
			}
			if done {
				a.state.Phase = control.Active
				m.mapSeq = a.mapSeq
				m.published = a.mapping
			}
		}
	case SealMap:
		if m.published.Length != 0 && v.Offset+v.Length > m.published.Length {
			return control.ErrDenied
		}
		if v.MapSeq != a.mapSeq || a.state.Phase == control.Active {
			return control.ErrDenied
		}
		// Close the old-admission gate before the external invalidation. A
		// failed fence leaves it closed; a retry must finish the same range.
		d, _ := q.ContentDigest()
		if a.fenced && a.digest != d {
			return control.ErrDenied
		}
		a.fenced = true
		a.digest = d
		m.fenced = true
		m.mapSeq = v.MapSeq
		a.state.Phase = control.Draining
		if c.Hooks.Fence == nil {
			return control.ErrAgain
		}
		if err := c.Hooks.Fence(q.Op, v); err != nil {
			return err
		}
		a.drained = true
	case PublishMap:
		if v.MapSeq != a.mapSeq || a.state.Phase == control.Active {
			return control.ErrDenied
		}
		if v.Entry != (Block{}) {
			entry, err := q.Mapping(data)
			if err != nil || entry != a.mapping {
				return ErrInvalid
			}
		}
		if v.Choice.Decision == control.Commit {
			if a.expected != 0 && !a.drained {
				return control.ErrAgain
			}
			if c.Self == c.Coordinator {
				for _, node := range c.Participants {
					bits := a.proofs[node]
					if a.expected != 0 && bits&(4|8) == 0 || v.Entry != (Block{}) && bits&(8|16) == 0 {
						return control.ErrAgain
					}
				}
			}
		}
		if c.Hooks.Publish == nil {
			return control.ErrAgain
		}
		a.pending, _ = q.ContentDigest()
		if err := c.Hooks.Publish(q.Op, v); err != nil {
			return err
		}
		m.mapSeq = v.MapSeq
		if v.Choice.Decision == control.Commit {
			m.fenced = v.Entry == (Block{})
			if !m.fenced {
				m.published = a.mapping
			}
			m.generation = v.NewGen
			a.state.Phase = control.Active
		} else {
			a.state.Phase = control.Aborted
		}
		a.state.Generation = m.generation
	default:
		return ErrInvalid
	}
	return nil
}
func (m *Machine) applyWait(a *activity, q Request, data []byte) error {
	c := m.cfg
	switch v := q.Body.(type) {
	case HoldWait:
		if m.owner != v.From || c.Hooks.Hold == nil {
			return control.ErrDenied
		}
		if err := c.Hooks.Hold(q.Op, v); err != nil {
			return err
		}
		a.wait = v
		a.state.Phase = control.Draining
	case RouteWait:
		if !a.wait.Thread.ID.Valid() || c.Hooks.Route == nil {
			return control.ErrDenied
		}
		if v.Choice.Decision == control.Commit {
			if a.expected == ^uint64(0) || a.wait.RunGen == ^uint64(0) || v.RunGen != a.wait.RunGen+1 {
				return control.ErrDenied
			}
		} else if v.RunGen != a.wait.RunGen {
			return control.ErrDenied
		}
		a.pending, _ = q.ContentDigest()
		if err := c.Hooks.Route(q.Op, v); err != nil {
			return err
		}
		if v.Choice.Decision == control.Commit {
			m.generation++
			m.owner = a.wait.To
			a.state = State{Phase: control.Active, Generation: m.generation, Peer: m.owner}
		} else {
			a.state.Phase = control.Aborted
		}
	case PreparePair:
		if c.Hooks.HoldPair == nil {
			return control.ErrAgain
		}
		if err := c.Hooks.HoldPair(q.Op, v); err != nil {
			return err
		}
		a.pair = v
		a.state.Phase = control.Prepared
	case DecidePair:
		if a.pair.YGen != v.YGen || v.Woken > a.pair.Wake || v.Moved > a.pair.Move || v.Choice.Decision == control.Abort && (v.Woken != 0 || v.Moved != 0) {
			return control.ErrDenied
		}
		list, err := v.ParseList(data)
		if err != nil {
			return err
		}
		if c.Hooks.ApplyPair == nil {
			return control.ErrAgain
		}
		a.pending, _ = q.ContentDigest()
		if err = c.Hooks.ApplyPair(q.Op, v, list); err != nil {
			return err
		}
		a.state.Progress = uint64(len(list))
		a.state.Phase = control.Settled
		if v.Choice.Decision == control.Abort {
			a.state.Phase = control.Aborted
		}
	default:
		return ErrInvalid
	}
	return nil
}

// Handle implements control.Endpoint for QUERY and pre-decision WITHDRAW.
// Withdrawal needs independent proof that no decision or active effect exists.
func (m *Machine) Handle(peer Peer, q control.Request) ([]byte, error) {
	if !m.mu.TryLock() {
		return nil, control.ErrAgain
	}
	defer m.mu.Unlock()
	c := m.cfg
	if m.closed || q.Family != c.Family || q.Object != c.Root || !peer.Valid() || !q.Op.Valid() || q.Method != 7 && q.Method != 8 {
		return nil, control.ErrDenied
	}
	x := Request{q.Method, q.Op, q.Object, q.Expected, q.Family}
	if !c.Hooks.Authorize(peer, x) {
		return nil, control.ErrDenied
	}
	a := m.entries[q.Op]
	if a == nil {
		return nil, control.ErrAgain
	}
	if q.Method == 7 || a.state.Phase == control.Aborted {
		return a.state.Bytes(), nil
	}
	if a.pending != (Digest{}) || a.stopping || peer != c.Coordinator || q.Op != m.current || q.Expected != a.expected || a.choice != 0 || a.state.Phase != control.Prepared || a.witness.Valid() || a.fenced || c.Hooks.Withdraw == nil || !c.Hooks.Proof(peer, x) {
		return nil, control.ErrDenied
	}
	if err := c.Hooks.Withdraw(q.Op); err != nil {
		return nil, err
	}
	if c.Family == ThreadFamily || c.Family == WaitFamily {
		m.transfer.Store(nil)
	}
	a.state.Phase = control.Aborted
	return a.state.Bytes(), nil
}
