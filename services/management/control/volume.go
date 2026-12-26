package control

import "slices"

// Session binds every mutating command to both independent generations.
type Session struct {
	Volume     Ref
	Generation uint64
	Writer     Peer
	Mount      Ref
	MountGen   uint64
	Op         Op
}
type VolumeIO interface {
	// Recover must prevent all pre-restart device requests from continuing.
	Recover(Ref) error
	// Flush reaches the actual stable medium after all admitted work drains.
	Flush(Ref) error
	// Ready checks the decision authority, resource grant and state of the
	// requested writer. ABORT also requires proof B never acquired delivery.
	Ready(decision Request, writer Peer) bool
}
type writerChange struct {
	Seal, Decision, Grant Request
	Old, New              Session
	State                 State
}
type volumeState struct {
	Current   Session
	Authority Peer // C boot that actually issued Current
	Changes   []writerChange
}
type Volume struct {
	j    *journal[volumeState]
	io   VolumeIO
	next uint64
	live map[uint64]bool
}

func OpenVolume(l Local, initial Session, io VolumeIO) (*Volume, error) {
	if io == nil || l.Fresh && (!initial.Writer.Valid() || initial.Generation == 0 || !initial.Mount.ID.Valid() || initial.MountGen == 0) {
		return nil, ErrInvalid
	}
	j, err := open(l, "storage", initial.Volume, volumeState{Current: initial, Authority: l.Self})
	if err != nil {
		return nil, err
	}
	if !l.Fresh {
		if err = io.Recover(initial.Volume); err != nil {
			return nil, err
		}
	}
	return &Volume{j: j, io: io, live: map[uint64]bool{}}, nil
}
func (v *Volume) Current() (Session, error) {
	if v.j.failed {
		return Session{}, ErrDisk
	}
	return v.j.v.Current, nil
}

// Inspect returns the local durable seal and decision for recovery. The
// decision can be known before the grant changes NoWriter to Active.
// This is never an authorization to begin device I/O.
func (v *Volume) Inspect(op Op) (State, uint32, error) {
	if v.j.failed {
		return State{}, 0, ErrDisk
	}
	for _, x := range v.j.v.Changes {
		if x.Seal.Op == op && op.Valid() {
			return x.State, x.Decision.Decision, nil
		}
	}
	return State{}, 0, ErrDenied
}

// Begin runs at the actual mutation boundary, including discard or flush.
// The caller uses only staged data, and calls Finish after hardware completion.
func (v *Volume) Begin(s Session) (uint64, error) {
	j := v.j
	if j.failed {
		return 0, ErrDisk
	}
	// Recovering the disk proves a former grant existed. It cannot recreate
	// a write channel from a previous storage boot. Older journal records
	// without a recorded authority are likewise closed to mutation.
	if j.v.Authority != j.Self || s != j.v.Current || !s.Writer.Valid() || v.next == ^uint64(0) {
		return 0, ErrDenied
	}
	if n := len(j.v.Changes); n > 0 && j.v.Changes[n-1].State.Phase != Active {
		return 0, ErrDenied
	}
	v.next++
	v.live[v.next] = true
	return v.next, nil
}
func (v *Volume) Finish(ticket uint64) error {
	if !v.live[ticket] {
		return ErrDenied
	}
	delete(v.live, ticket)
	return nil
}

func (v *Volume) Handle(peer Peer, q Request) ([]byte, error) { return reply(v.apply(peer, q)) }
func (v *Volume) apply(peer Peer, q Request) (State, error) {
	j := v.j
	if j.failed {
		return State{}, ErrDisk
	}
	if q.Method == 23 {
		if _, err := q.MarshalBinary(); err != nil {
			return State{}, err
		}
		if !peer.Valid() || !j.Authorize(peer, q) {
			return State{}, ErrDenied
		}
	} else if err := j.check(peer, q); err != nil {
		return State{}, err
	}
	data := j.v
	data.Changes = slices.Clone(data.Changes)
	i := slices.IndexFunc(data.Changes, func(x writerChange) bool { return x.Seal.Op == q.Op })
	if i < 0 {
		old := data.Current
		if q.Method != 30 || old.Writer != peer || old.Mount != q.Mount || q.Expected != old.Generation || old.Generation > ^uint64(0)-2 || q.MountGen != old.MountGen || q.Next == peer || q.MountGen == ^uint64(0) || !j.allow(peer, q) {
			return State{}, ErrDenied
		}
		if n := len(data.Changes); n != 0 && data.Changes[n-1].State.Phase != Active {
			return State{}, ErrDenied
		}
		data.Changes = append(data.Changes, writerChange{Seal: q, Old: old, State: State{Draining, Hardware, old.Generation, old.Writer, uint64(len(v.live))}})
		// Persist the gate before waiting. A restart never silently reopens A.
		if err := j.save(data); err != nil {
			return State{}, err
		}
		i = len(data.Changes) - 1
	}
	x := &data.Changes[i]
	if peer != x.Old.Writer && peer != x.Seal.Next {
		return State{}, ErrDenied
	}
	switch q.Method {
	case 7:
		if q.Family != Storage || q.Expected != 0 && q.Expected != x.Seal.Expected && q.Expected != x.Seal.Expected+1 {
			return State{}, ErrDenied
		}
		return x.State, nil
	case 30:
		if peer != x.Old.Writer || !same(x.Seal, q) {
			return State{}, ErrDenied
		}
		if x.State.Phase != Draining {
			return x.State, nil
		}
		if len(v.live) != 0 {
			return State{Draining, Hardware, x.Old.Generation, x.Old.Writer, uint64(len(v.live))}, nil
		}
		if err := v.io.Flush(q.Object); err != nil {
			return State{}, err
		}
		data.Current.Writer = Peer{}
		data.Current.Generation++
		data.Current.Op = q.Op
		x.State = State{Phase: NoWriter, Generation: data.Current.Generation}
	case 23:
		if peer != x.Old.Writer || q.Object != x.Old.Mount || q.Expected != x.Old.MountGen || q.Transfer.From != peer || q.Transfer.To != x.Seal.Next || !slices.Contains(q.Transfer.External, j.root) {
			return State{}, ErrDenied
		}
		if x.Decision.Method != 0 {
			if !same(x.Decision, q) {
				return State{}, ErrDenied
			}
			return x.State, nil
		}
		if x.State.Phase != NoWriter {
			return State{}, ErrAgain
		}
		x.Decision = q
	case 31:
		if x.Grant.Method != 0 {
			if peer != x.New.Writer || !same(x.Grant, q) {
				return State{}, ErrDenied
			}
			return x.State, nil
		}
		if x.State.Phase != NoWriter || x.Decision.Method == 0 || q.Expected != data.Current.Generation || q.Mount != x.Old.Mount {
			return State{}, ErrDenied
		}
		writer, gen := x.Seal.Next, x.Old.MountGen+1
		if x.Decision.Decision == Abort {
			writer, gen = x.Old.Writer, x.Old.MountGen
		}
		if peer != writer || q.MountGen != gen || !j.allow(peer, q) || !v.io.Ready(x.Decision, peer) {
			return State{}, ErrDenied
		}
		x.New = Session{j.root, q.Expected + 1, peer, q.Mount, gen, q.Op}
		x.Grant = q
		data.Current = x.New
		data.Authority = j.Self
		x.State = State{Phase: Active, Generation: x.New.Generation, Peer: peer}
	default:
		return State{}, ErrDenied
	}
	return saved(j, data, x.State)
}
