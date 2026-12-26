package chimera

import (
	"math"
	"sync"
)

// Business is the closed HostError set. Transport errors are handled by
// the IDL provider and never cast to a business result.
type Business int32

const (
	OK Business = iota
	Invalid
	Denied
	Unsupported
	Stale
	Busy
	NoResource
	Closed
	Conflict
	IO
	Quarantined
)

type State uint32

const (
	Prepared State = iota + 1
	Starting
	Running
	Pausing
	Paused
	Stopping
	Stopped
	Isolated
)

type Status struct {
	Instance, Generation, StateSeq uint64
	State                          State
	Flags                          uint32
	Code, Blockers                 uint64
}

const (
	Execution uint64 = 1 << iota
	Faults
	Devices
	DMA
	Mappings
	Callbacks
	allBlockers = Execution | Faults | Devices | DMA | Mappings | Callbacks
)

type Action uint32

const (
	Start Action = iota + 2
	Pause
	Resume
	Stop
)

type Request struct {
	Operation [16]byte
	Action    Action
	Seq, Code uint64
	Force     bool
}
type receipt struct {
	request Request
	seq     uint64
}
type operationKey struct {
	subject uint64
	id      [16]byte
}

// Instance belongs to the supervisor. A provider may construct it only
// after admission, reservation and creation of a stopped execution context.
// Guest references do not expose completion or reclaim authority.
type Instance struct {
	mu       sync.Mutex
	status   Status
	backend  uint32
	receipts map[operationKey]receipt
	pending  Intent
	changed  chan struct{}
}

type Intent struct {
	Action    Action
	Seq, Code uint64
	Force     bool
}

func NewPrepared(id, gen uint64, backend uint32) (*Instance, Business) {
	if id == 0 || gen == 0 || backend < 1 || backend > 3 {
		return nil, Invalid
	}
	return &Instance{
		status:  Status{Instance: id, Generation: gen, StateSeq: 1, State: Prepared},
		backend: backend, receipts: make(map[operationKey]receipt), changed: make(chan struct{}),
	}, OK
}

// Grant must be called only by the authenticated IDL installer. Supervisor
// code owns the Instance, clients see only the narrower Guest session.
type Guest struct {
	owner                   *Instance
	subject                 uint64
	operator, force, closed bool
}

func (i *Instance) Grant(subject uint64, operator, force bool) (*Guest, Business) {
	i.mu.Lock()
	defer i.mu.Unlock()
	if subject == 0 || force && !operator {
		return nil, Invalid
	}
	if operator && i.status.State >= Stopping {
		return nil, Closed
	}
	return &Guest{owner: i, subject: subject, operator: operator, force: force}, OK
}

func (g *Guest) Close() Business {
	i := g.owner
	i.mu.Lock()
	defer i.mu.Unlock()
	if g.closed {
		return Closed
	}
	g.closed = true
	i.notify()
	return OK
}
func (i *Instance) notify() {
	close(i.changed)
	i.changed = make(chan struct{})
}

// Snapshot returns a one-shot change edge armed under the status lock.
// Re-read status after each edge, including when another session closes.
func (g *Guest) Snapshot() (Status, <-chan struct{}, Business) {
	i := g.owner
	i.mu.Lock()
	defer i.mu.Unlock()
	if g.closed {
		return Status{}, nil, Closed
	}
	return i.status, i.changed, OK
}
func (s Status) Ready(mask uint32) (bool, Business) {
	var target State
	switch mask {
	case 1:
		target = Running
	case 2:
		target = Paused
	case 4:
		target = Stopped
	case 8:
		target = Isolated
	default:
		return false, Invalid
	}
	if s.State == target {
		return true, OK
	}
	if s.State == Stopped || s.State >= Stopping && target < Stopping {
		return false, Closed
	}
	return false, OK
}

// Submit atomically records the receipt and a single dispatch intent.
// Stop supersedes any untaken intent. A late completion must present the
// original state sequence and cannot restore execution.
func (g *Guest) Submit(r Request) (uint64, Business) {
	i := g.owner
	i.mu.Lock()
	defer i.mu.Unlock()
	if g.closed {
		return 0, Closed
	}
	if !g.operator || r.Force && !g.force {
		return 0, Denied
	}
	if r.Operation == [16]byte{} || r.Action < Start || r.Action > Stop ||
		r.Action != Stop && (r.Force || r.Code != 0) {
		return 0, Invalid
	}
	key := operationKey{g.subject, r.Operation}
	if old, ok := i.receipts[key]; ok {
		if old.request != r {
			return 0, Conflict
		}
		return old.seq, OK
	}
	s := &i.status
	if s.StateSeq != r.Seq {
		return 0, Stale
	}
	if s.State >= Stopping {
		return 0, Closed
	}
	if s.StateSeq >= math.MaxUint64-4 {
		return 0, NoResource
	}
	switch r.Action {
	case Start:
		if s.State != Prepared {
			return 0, Busy
		}
		s.State = Starting
	case Resume:
		if s.State != Paused {
			return 0, Busy
		}
		s.State = Starting
	case Pause:
		if s.State != Running {
			return 0, Busy
		}
		s.State = Pausing
	case Stop:
		s.State = Stopping
		s.Blockers = allBlockers
	}
	s.StateSeq++
	i.receipts[key] = receipt{r, s.StateSeq}
	i.pending = Intent{r.Action, s.StateSeq, r.Code, r.Force}
	i.notify()
	return s.StateSeq, OK
}

func (i *Instance) TakeIntent() (Intent, bool) {
	i.mu.Lock()
	defer i.mu.Unlock()
	pending := i.pending
	i.pending = Intent{}
	return pending, pending.Seq != 0
}

// Progress comes only from the supervisor after it has rechecked execution,
// KHI acceptance and cleanup evidence. Remaining names every outstanding
// obligation, including those whose status is uncertain.
type Progress struct {
	Seq                                             uint64
	Executed, Accepted, AllOffCPU, Failed, Verified bool
	Remaining, Code                                 uint64
}

func (i *Instance) Complete(p Progress) Business {
	i.mu.Lock()
	defer i.mu.Unlock()
	s := &i.status
	if s.StateSeq != p.Seq {
		return Stale
	}
	if i.pending.Seq != 0 {
		return Busy
	}
	if p.Remaining&^uint64(allBlockers) != 0 {
		return Invalid
	}
	if s.StateSeq == math.MaxUint64 {
		return NoResource
	}
	switch s.State {
	case Starting, Pausing:
		if p.Failed {
			s.State = Stopping
			s.Blockers = allBlockers
			i.pending = Intent{Action: Stop, Seq: p.Seq + 1, Code: p.Code}
		} else if s.State == Starting {
			if i.backend == 1 && !p.Executed || i.backend != 1 && !p.Accepted {
				return Busy
			}
			s.State = Running
		} else {
			if !p.AllOffCPU {
				return Busy
			}
			s.State = Paused
		}
	case Stopping, Isolated:
		if p.Failed {
			if p.Remaining == 0 {
				return Invalid
			}
			s.State = Isolated
			s.Flags = 2
		} else if p.Remaining == 0 {
			if !p.AllOffCPU || !p.Verified {
				return Busy
			}
			s.State = Stopped
			s.Flags = 1
			s.Code = p.Code
		}
		if s.Blockers == p.Remaining && !p.Failed && p.Remaining != 0 {
			return Busy
		}
		s.Blockers = p.Remaining
	default:
		return Conflict
	}
	s.StateSeq++
	i.notify()
	return OK
}
