package control

import "slices"

type amountRecord struct {
	Request Request
	State   State
}
type budget struct {
	Generation  uint64
	Limit, Free [4]uint64
	Charges     []charge
	Transfers   []amountRecord
}

// Domain owns only its assigned units. A pending outbound deduction cannot
// be locally released, even after reboot or a lost acknowledgement.
type Domain struct{ j *journal[budget] }

func OpenDomain(l Local, root Ref, gen uint64, limit, free [4]uint64) (*Domain, error) {
	if gen == 0 {
		return nil, ErrInvalid
	}
	for i, n := range free {
		if n > limit[i] {
			return nil, ErrInvalid
		}
	}
	j, err := open(l, "domain", root, budget{Generation: gen, Limit: limit, Free: free})
	if err != nil {
		return nil, err
	}
	if j.v.Generation != gen || j.v.Limit != limit {
		return nil, ErrDenied
	}
	return &Domain{j}, nil
}
func (d *Domain) Available() [4]uint64 {
	if d.j.failed {
		return [4]uint64{}
	}
	return d.j.v.Free
}

// InspectTransfer reads a local receipt, including one retained across a
// boot change. It cannot send a transfer or refresh either participant.
func (d *Domain) InspectTransfer(q Request) (State, error) {
	if d.j.failed {
		return State{}, ErrDisk
	}
	for _, record := range d.j.v.Transfers {
		if same(record.Request, q) {
			return record.State, nil
		}
	}
	return State{}, ErrDenied
}
func (d *Domain) Hold(q Request) (State, error) {
	j := d.j
	if q.Method != 10 || q.From != j.Self {
		return State{}, ErrDenied
	}
	return d.move(j.Self, q)
}
func (d *Domain) move(peer Peer, q Request) (State, error) {
	j := d.j
	if err := j.check(peer, q); err != nil {
		return State{}, err
	}
	v := j.v
	if q.Method != 10 || q.From != peer || q.Expected != v.Generation || q.From != j.Self && q.To != j.Self {
		return State{}, ErrDenied
	}
	for _, r := range v.Transfers {
		if r.Request.Op == q.Op {
			if !same(r.Request, q) {
				return State{}, ErrDenied
			}
			return r.State, nil
		}
	}
	if !j.allow(peer, q) {
		return State{}, ErrDenied
	}
	i := q.Unit - 1
	s := State{Prepared, Participants, v.Generation, q.From, q.Amount}
	if q.From == j.Self {
		if v.Free[i] < q.Amount {
			return State{}, ErrAgain
		}
		v.Free[i] -= q.Amount
	} else {
		// Uncertain outbound receipts continue to count against this local limit.
		summary := v.count(i)
		held := summary.Available + summary.Used + summary.Reserved + summary.Pending + summary.Quarantined
		if q.Amount > v.Limit[i]-held {
			return State{}, ErrDenied
		}
		v.Free[i] += q.Amount
		s.Phase, s.Reason, s.Peer = Active, Clear, j.Self
	}
	v.Transfers = append(slices.Clone(v.Transfers), amountRecord{q, s})
	return saved(j, v, s)
}

func (d *Domain) Handle(peer Peer, q Request) ([]byte, error) {
	if q.Method == 10 {
		if q.To != d.j.Self {
			return nil, ErrDenied
		}
		return reply(d.move(peer, q))
	}
	if err := d.j.check(peer, q); err != nil {
		return nil, err
	}
	if q.Method == 7 && q.Family == Quota {
		for _, x := range d.j.v.Transfers {
			if x.Request.Op == q.Op && (q.Expected == 0 || q.Expected == x.Request.Expected) && (peer == x.Request.From || peer == x.Request.To) {
				return x.State.Bytes(), nil
			}
		}
	}
	return nil, ErrDenied
}

// Received accepts only the authenticated destination's matching method 10
// result or its method 7 recovery result. A successful transfer back requires
// a different reverse operation.
func (d *Domain) Received(peer Peer, q Request, response State) error {
	j := d.j
	if err := j.check(peer, q); err != nil {
		return err
	}
	if peer != q.To || q.From != j.Self || response != (State{Active, Clear, q.Expected, q.To, q.Amount}) {
		return ErrDenied
	}
	v := j.v
	v.Transfers = slices.Clone(v.Transfers)
	for i := range v.Transfers {
		x := &v.Transfers[i]
		if same(x.Request, q) {
			if x.State.Phase == Settled {
				return nil
			}
			x.State = State{Settled, Clear, q.Expected, q.To, q.Amount}
			return j.save(v)
		}
	}
	return ErrDenied
}

type reservation struct {
	Request Request
	Placer  Peer
	State   State
}
type promise struct {
	Request Request
	Placer  Peer
	State   State
}
type inventory struct {
	Generation uint64
	Free       [4]uint64
	Held       []reservation
	Locked     []promise
}
type ResourceChecks interface {
	// Available verifies physical backing, target identity and domain budget.
	Available(Peer, Request) bool
	// Permit verifies ALL responsible providers' commitments, the target
	// generation and any necessary source-stop proof, not just this lock.
	Permit(Peer, Request) bool
	UnusedOrStopped(Peer, Request) bool
}

type Provider struct {
	j      *journal[inventory]
	checks ResourceChecks
}

func OpenProvider(l Local, root Ref, gen uint64, capacity [4]uint64, checks ResourceChecks) (*Provider, error) {
	if checks == nil || gen == 0 {
		return nil, ErrInvalid
	}
	j, err := open(l, "provider", root, inventory{Generation: gen, Free: capacity})
	if err != nil {
		return nil, err
	}
	if j.v.Generation != gen {
		return nil, ErrDenied
	}
	// The complete physical inventory must still be present. Replaying
	// an old record over a resized backing cannot mint a new last unit.
	remaining := capacity
	for _, x := range j.v.Held {
		q := x.Request
		if q.Method != 11 || q.Expected != gen || q.Object != root || q.Unit < 1 || q.Unit > 4 || q.Amount == 0 || x.State.Peer.Node != l.Self.Node {
			return nil, ErrDisk
		}
		switch x.State.Phase {
		case Prepared, Decided, Active:
			if remaining[q.Unit-1] < q.Amount {
				return nil, ErrDenied
			}
			remaining[q.Unit-1] -= q.Amount
		case Aborted:
		default:
			return nil, ErrDisk
		}
	}
	if remaining != j.v.Free {
		return nil, ErrDenied
	}
	return &Provider{j, checks}, nil
}

// Inspect reads an exact local reservation or promise. It is independent
// of live authority, and can never serve as an execution permit.
func (p *Provider) Inspect(placer Peer, q Request) (State, error) {
	if p.j.failed {
		return State{}, ErrDisk
	}
	for _, x := range p.j.v.Held {
		if x.Placer == placer && same(x.Request, q) {
			return x.State, nil
		}
	}
	for _, x := range p.j.v.Locked {
		if x.Placer == placer && same(x.Request, q) {
			return x.State, nil
		}
	}
	return State{}, ErrDenied
}
func (p *Provider) Available() [4]uint64 {
	if p.j.failed {
		return [4]uint64{}
	}
	return p.j.v.Free
}
func (p *Provider) Handle(peer Peer, q Request) ([]byte, error) { return reply(p.apply(peer, q)) }
func (p *Provider) apply(peer Peer, q Request) (State, error) {
	j := p.j
	if err := j.check(peer, q); err != nil {
		return State{}, err
	}
	v := j.v
	if q.Expected != v.Generation && (q.Method != 7 || q.Expected != 0) {
		return State{}, ErrDenied
	}
	if (q.Method == 7 || q.Method == 8) && q.Family != Reserve {
		return State{}, ErrDenied
	}
	v.Held = slices.Clone(v.Held)
	v.Locked = slices.Clone(v.Locked)
	for i := range v.Held {
		x := &v.Held[i]
		if x.Request.Op != q.Op {
			continue
		}
		if peer != x.Placer {
			return State{}, ErrDenied
		}
		if q.Method == 7 || same(x.Request, q) {
			return x.State, nil
		}
		if q.Method != 8 && (q.Method != 13 || x.Request.Plan != q.Plan) {
			return State{}, ErrDenied
		}
		if x.State.Phase == Aborted {
			return x.State, nil
		}
		if x.State.Phase != Prepared && !p.checks.UnusedOrStopped(peer, x.Request) {
			return State{}, ErrAgain
		}
		for k := range v.Locked {
			lock := &v.Locked[k]
			if lock.Request.Plan == x.Request.Plan {
				lock.State.Phase = Aborted
			}
		}
		v.Free[x.Request.Unit-1] += x.Request.Amount
		x.State.Phase = Aborted
		return saved(j, v, x.State)
	}
	for _, x := range v.Locked {
		if x.Request.Op == q.Op {
			if peer == x.Placer && (same(x.Request, q) || q.Method == 7) {
				return x.State, nil
			}
			return State{}, ErrDenied
		}
		if x.Request.Plan == q.Plan {
			return State{}, ErrDenied
		}
	}
	if !j.allow(peer, q) {
		return State{}, ErrDenied
	}
	switch q.Method {
	case 11:
		if v.Free[q.Unit-1] < q.Amount || !p.checks.Available(peer, q) {
			return State{}, ErrAgain
		}
		v.Free[q.Unit-1] -= q.Amount
		s := State{Prepared, Clear, v.Generation, j.Self, q.Amount}
		v.Held = append(v.Held, reservation{q, peer, s})
		return saved(j, v, s)
	case 12:
		found := 0
		for i := range v.Held {
			x := &v.Held[i]
			if x.Request.Plan != q.Plan {
				continue
			}
			if x.Placer != peer || x.State.Phase != Prepared || x.State.Peer != j.Self || !slices.Contains(q.Reservations, ID{x.Request.Op.Epoch, x.Request.Op.Serial}) {
				return State{}, ErrDenied
			}
			found++
			x.State.Phase = Decided
		}
		if found != len(q.Reservations) {
			return State{}, ErrDenied
		}
		s := State{Decided, Clear, v.Generation, j.Self, 0}
		v.Locked = append(v.Locked, promise{q, peer, s})
		return saved(j, v, s)
	}
	return State{}, ErrDenied
}

// Consume is called immediately before use, after a separate execution
// permit. It records possible consumption even if actual dispatch is lost.
func (p *Provider) Consume(peer Peer, op Op) error {
	j := p.j
	v := j.v
	v.Held = slices.Clone(v.Held)
	for i := range v.Held {
		x := &v.Held[i]
		if x.Request.Op != op || peer != x.Placer {
			continue
		}
		if x.State.Phase != Decided || x.State.Peer != j.Self || !j.allow(peer, x.Request) {
			return ErrDenied
		}
		for _, lock := range v.Locked {
			if lock.Placer == peer && lock.Request.Plan == x.Request.Plan && lock.State.Phase == Decided && lock.State.Peer == j.Self && p.checks.Permit(peer, lock.Request) {
				x.State.Phase = Active
				return j.save(v)
			}
		}
	}
	return ErrDenied
}

// Accounting counts mutually exclusive local categories. Matching sender
// and receiver receipts refer to one transfer. Never sum both sides without
// reconciling the underlying Op.
type Accounting struct {
	Available, Reserved, Used, Pending, Quarantined uint64
}
type charge struct {
	Request Request
	Phase   uint32
}

func (b budget) count(i uint32) Accounting {
	out := Accounting{Available: b.Free[i]}
	for _, r := range b.Transfers {
		if r.Request.Unit == i+1 && r.State.Phase == Prepared {
			out.Pending += r.Request.Amount
		}
	}
	for _, r := range b.Charges {
		if r.Request.Unit != i+1 {
			continue
		}
		switch r.Phase {
		case Prepared:
			out.Reserved += r.Request.Amount
		case Active:
			out.Used += r.Request.Amount
		case Isolated:
			out.Quarantined += r.Request.Amount
		}
	}
	return out
}
func (d *Domain) Count(unit uint32) (Accounting, error) {
	if d.j.failed {
		return Accounting{}, ErrDisk
	}
	if unit < 1 || unit > 4 {
		return Accounting{}, ErrInvalid
	}
	return d.j.v.count(unit - 1), nil
}

// Charge is the domain's local side of a placement, independent of the
// physical provider. q carries the plan, target, quantity and operation of
// method 11, but names the domain budget and its own generation. Transition
// to Settled requires fresh local proof that the units may return. A timeout
// or uncertainty only allows quarantine.
func (d *Domain) Charge(q Request, phase uint32, reusable func(Request) bool) error {
	j := d.j
	if err := j.check(j.Self, q); err != nil {
		return err
	}
	v := j.v
	if q.Method != 11 || q.Expected != v.Generation {
		return ErrDenied
	}
	v.Charges = slices.Clone(v.Charges)
	i := q.Unit - 1
	for index := range v.Charges {
		c := &v.Charges[index]
		if c.Request.Op != q.Op {
			continue
		}
		if !same(c.Request, q) {
			return ErrDenied
		}
		if c.Phase == phase {
			return nil
		}
		switch phase {
		case Active:
			if c.Phase != Prepared || !j.allow(j.Self, q) {
				return ErrDenied
			}
		case Isolated:
			if c.Phase != Active && c.Phase != Prepared {
				return ErrDenied
			}
		case Settled:
			if reusable == nil || !reusable(q) {
				return ErrDenied
			}
			v.Free[i] += q.Amount
		default:
			return ErrDenied
		}
		c.Phase = phase
		return j.save(v)
	}
	if phase != Prepared || !j.allow(j.Self, q) {
		return ErrDenied
	}
	if q.Amount > v.Free[i] {
		return ErrAgain
	}
	v.Free[i] -= q.Amount
	v.Charges = append(v.Charges, charge{q, Prepared})
	return j.save(v)
}
