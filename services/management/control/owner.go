package control

import (
	"crypto/sha256"
	"slices"
)

// ObjectIO is implemented by the actual responsibility owner. No wire bit
// can substitute for a service drain, sealed transfer token or independent
// verification of an external execution point.
type ObjectIO interface {
	Prepare(Request) bool
	Block(Peer, Request) ([]byte, error)
	Validate(Transfer, [][]byte) bool
	Quiesce(Ref, uint64) error
	External(decision Request, point Ref, phase uint32) bool
	Ready(decision Request, blocks [][]byte) bool
}

type handoff struct {
	Start, Final, Decision, Result Request
	Blocks                         [][]byte
	Stopped, Verified              bool
	State                          State
}
type ownerState struct {
	Owner      Peer
	Generation uint64
	Moves      []handoff
}
type Owner struct {
	j  *journal[ownerState]
	io ObjectIO
}

func OpenOwner(l Local, root Ref, owner Peer, gen uint64, io ObjectIO) (*Owner, error) {
	if io == nil || l.Fresh && (!owner.Valid() || gen == 0) {
		return nil, ErrInvalid
	}
	j, err := open(l, "owner", root, ownerState{Owner: owner, Generation: gen})
	if err != nil {
		return nil, err
	}
	return &Owner{j, io}, nil
}

// Serving is checked at each local admission point. Durable handoff records
// do not restore volatile service state or authorize a new boot.
func (o *Owner) Serving(gen uint64) bool {
	j := o.j
	if j.failed || j.v.Generation != gen || j.v.Owner != j.Self {
		return false
	}
	if n := len(j.v.Moves); n != 0 {
		x := j.v.Moves[n-1]
		if x.Stopped && x.State.Phase != Active {
			return false
		}
	}
	return true
}

func (o *Owner) find(op Op) (ownerState, *handoff) {
	v := o.j.v
	v.Moves = slices.Clone(v.Moves)
	for i := range v.Moves {
		if v.Moves[i].Start.Op == op {
			return v, &v.Moves[i]
		}
	}
	return v, nil
}

// Start is durable at A before sending 20. The remote Handle(20) records B's
// independent preparation, with no authority to execute.
func (o *Owner) Start(q Request) error {
	j := o.j
	if err := j.check(j.Self, q); err != nil {
		return err
	}
	if q.Method != 20 || q.Transfer.From != j.Self {
		return ErrDenied
	}
	_, err := o.begin(q)
	return err
}
func (o *Owner) begin(q Request) (State, error) {
	j := o.j
	v, x := o.find(q.Op)
	if x != nil {
		if !same(x.Start, q) {
			return State{}, ErrDenied
		}
		return x.State, nil
	}
	if v.Owner != q.Transfer.From || v.Generation != q.Expected || !j.allow(v.Owner, q) || !o.io.Prepare(q) {
		return State{}, ErrDenied
	}
	if n := len(v.Moves); n != 0 {
		p := v.Moves[n-1].State.Phase
		if p != Settled && p != Aborted && p != Active {
			return State{}, ErrAgain
		}
	}
	s := State{Preparing, Participants, v.Generation, v.Owner, 0}
	v.Moves = append(v.Moves, handoff{Start: q, State: s})
	return saved(j, v, s)
}

func (o *Owner) Stop(op Op) error {
	j := o.j
	if j.failed {
		return ErrDisk
	}
	v, x := o.find(op)
	if x == nil || x.Start.Transfer.From != j.Self || x.Decision.Method != 0 {
		return ErrDenied
	}
	if !x.Stopped {
		x.Stopped = true
		x.State.Phase = Draining
		if err := j.save(v); err != nil {
			return err
		}
	}
	if err := o.io.Quiesce(j.root, x.Start.Expected); err != nil {
		return err
	}
	x.Verified = true
	return j.save(v)
}

// TargetPrepared consumes an authenticated 22 reply and the sender's own
// final digest. A transport receipt can never stand in for this reply.
func (o *Owner) TargetPrepared(peer Peer, q Request, response State) error {
	j := o.j
	if err := j.check(peer, q); err != nil {
		return err
	}
	v, x := o.find(q.Op)
	if x == nil || q.Method != 22 || !x.Verified || x.Start.Transfer.From != j.Self || peer != x.Start.Transfer.To || q.Expected != x.Start.Expected || response.Phase != Prepared || response.Generation != q.Expected || response.Peer != j.Self || response.Progress != uint64(q.Count) {
		return ErrDenied
	}
	if x.Final.Method != 0 {
		if !same(x.Final, q) {
			return ErrDenied
		}
		return nil
	}
	if x.Decision.Method != 0 {
		return ErrDenied
	}
	x.Final = q
	x.State = response
	return j.save(v)
}

// Decide returns a sendable 23 only after durable commit or abort. A failed
// Save is terminal until recovery determines which generation survived.
func (o *Owner) Decide(op Op, decision uint32) (Request, error) {
	j := o.j
	if j.failed {
		return Request{}, ErrDisk
	}
	v, x := o.find(op)
	if x == nil || x.Start.Transfer.From != j.Self || decision != Commit && decision != Abort {
		return Request{}, ErrDenied
	}
	if x.Decision.Method != 0 {
		if x.Decision.Decision != decision {
			return Request{}, ErrDenied
		}
		return x.Decision, nil
	}
	q := x.Start
	q.Method = 23
	q.Decision = decision
	q.Digest = x.Final.Digest
	if decision == Commit {
		if !x.Verified || x.Final.Method != 22 || !j.allow(q.Transfer.To, q) {
			return Request{}, ErrDenied
		}
		for _, r := range q.Transfer.External {
			if !o.io.External(q, r, Draining) {
				return Request{}, ErrAgain
			}
		}
		if !j.allow(q.Transfer.To, q) {
			return Request{}, ErrAgain
		}
		v.Owner, v.Generation = q.Transfer.To, q.Transfer.NewGen
	}
	x.Decision = q
	x.State = State{Decided, Participants, v.Generation, v.Owner, 0}
	if err := j.save(v); err != nil {
		return Request{}, err
	}
	return q, nil
}

func (o *Owner) Handle(peer Peer, q Request) ([]byte, error) { return reply(o.apply(peer, q)) }
func (o *Owner) apply(peer Peer, q Request) (State, error) {
	j := o.j
	if err := j.check(peer, q); err != nil {
		return State{}, err
	}
	if q.Method == 20 {
		if q.Transfer.From != peer || q.Transfer.To != j.Self {
			return State{}, ErrDenied
		}
		return o.begin(q)
	}
	v, x := o.find(q.Op)
	if x == nil {
		return State{}, ErrDenied
	}
	t := x.Start.Transfer
	if q.Method == 7 && q.Family == Ownership && (q.Expected == 0 || q.Expected == x.Start.Expected) && (peer == t.From || peer == t.To) {
		return x.State, nil
	}
	if q.Expected != x.Start.Expected {
		return State{}, ErrDenied
	}
	if q.Method == 24 {
		if peer != t.To || j.Self != t.From || x.Decision.Decision != Commit || q.Digest != x.Decision.Digest || q.NewGen != t.NewGen {
			return State{}, ErrDenied
		}
		if x.Result.Method != 0 {
			return x.State, nil
		}
		for _, r := range t.External {
			if !o.io.External(x.Decision, r, Settled) {
				return State{}, ErrAgain
			}
		}
		if !o.io.Ready(x.Decision, nil) {
			return State{}, ErrAgain
		}
		x.Result = q
		x.State = State{Settled, Clear, t.NewGen, t.To, 0}
		return saved(j, v, x.State)
	}
	if peer != t.From || j.Self != t.To {
		return State{}, ErrDenied
	}
	switch q.Method {
	case 21:
		if uint64(q.Index) > uint64(len(x.Blocks)) {
			return State{}, ErrInvalid
		}
		data, err := o.io.Block(peer, q)
		if err != nil {
			return State{}, err
		}
		if uint64(len(data)) != q.Bytes {
			return State{}, ErrDenied
		}
		if int(q.Index) < len(x.Blocks) {
			if !slices.Equal(data, x.Blocks[q.Index]) {
				return State{}, ErrDenied
			}
			return x.State, nil
		}
		if x.Final.Method != 0 || x.Decision.Method != 0 || x.State.Phase != Preparing || !j.allow(peer, q) {
			return State{}, ErrDenied
		}
		x.Blocks = append(slices.Clone(x.Blocks), slices.Clone(data))
		x.State.Progress++
	case 22:
		if x.Final.Method != 0 {
			if !same(x.Final, q) {
				return State{}, ErrDenied
			}
			return x.State, nil
		}
		if x.State.Phase != Preparing || uint64(len(x.Blocks)) != uint64(q.Count) {
			return State{}, ErrDenied
		}
		h := sha256.New()
		var total uint64
		for _, b := range x.Blocks {
			total += uint64(len(b))
			h.Write(b)
		}
		if total != q.Total || Digest(h.Sum(nil)) != q.Digest || !o.io.Validate(t, x.Blocks) {
			return State{}, ErrDenied
		}
		x.Final = q
		x.State = State{Prepared, Clear, q.Expected, t.From, uint64(q.Count)}
	case 23:
		want := x.Start
		want.Method = 23
		want.Decision = q.Decision
		want.Digest = q.Digest
		if !same(want, q) {
			return State{}, ErrDenied
		}
		if x.Decision.Method != 0 {
			if !same(x.Decision, q) {
				return State{}, ErrDenied
			}
			return x.State, nil
		}
		if q.Decision == Commit {
			if x.State.Phase != Prepared || q.Digest != x.Final.Digest {
				return State{}, ErrDenied
			}
			v.Owner, v.Generation = t.To, t.NewGen
			x.Stopped = true
			x.State = State{Decided, Authority, t.NewGen, t.To, 0}
		} else {
			if q.Digest != x.Final.Digest {
				return State{}, ErrDenied
			}
			x.State = State{Aborted, Clear, q.Expected, t.From, 0}
		}
		x.Decision = q
	default:
		return State{}, ErrDenied
	}
	return saved(j, v, x.State)
}

// Activate is a separate operation from receiving 23. For ABORT the old
// owner needs proof that B cannot activate and any new external grants are
// installed. For COMMIT only B can activate, and only with intact state.
func (o *Owner) Activate(op Op) (State, error) {
	j := o.j
	if j.failed {
		return State{}, ErrDisk
	}
	v, x := o.find(op)
	if x == nil || x.Decision.Method != 23 || j.Self != v.Owner {
		return State{}, ErrDenied
	}
	q := x.Decision
	if q.Decision == Commit && q.Transfer.To != j.Self || q.Decision == Abort && q.Transfer.From != j.Self {
		return State{}, ErrDenied
	}
	if x.State.Phase == Active || x.State.Phase == Aborted {
		return x.State, nil
	}
	if x.State.Phase != Decided || !j.allow(j.Self, q) {
		return State{}, ErrDenied
	}
	for _, r := range q.Transfer.External {
		if !o.io.External(q, r, Active) {
			return State{}, ErrAgain
		}
	}
	if !o.io.Ready(q, x.Blocks) || !j.allow(j.Self, q) {
		return State{}, ErrAgain
	}
	x.Stopped = false
	x.State = State{Active, Clear, v.Generation, j.Self, 0}
	if q.Decision == Abort {
		x.State.Phase = Aborted
	}
	return saved(j, v, x.State)
}

// Inspect reads the local durable handoff for service recovery. It grants
// no authority to activate or send a decision from a replacement boot.
// External callers must use the authenticated method 7 path.
func (o *Owner) Inspect(op Op) (State, error) {
	if o.j.failed {
		return State{}, ErrDisk
	}
	_, x := o.find(op)
	if x == nil || !op.Valid() {
		return State{}, ErrDenied
	}
	return x.State, nil
}
