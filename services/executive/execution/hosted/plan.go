// Package hosted tracks decisions for external ABI threads of one trusted
// kernel instance. The scheduler serializes these transitions with its
// protected Thread operations. No capability or guest pointer is stored.
package hosted

const CPUs = 64
const Tasks = 64

type Status uint8

const (
	OK Status = iota
	Stale
	Busy
	Denied
	Exhausted
)

type Key struct{ Instance, Generation uint64 }
type Task struct {
	Key
	Thread, ID uint64
}
type Permit struct {
	Task
	CPU, Decision uint64
}
type Fault struct {
	Task
	ID, Owner uint64
}

// Value is an opaque nonzero completion record number, never an address.
type Resume struct {
	Fault
	Value, Seen uint64
	Terminate   bool
}
type state uint8

const (
	ready state = iota
	executing
	taken
	resuming
	stopped
	exited
)

type slot struct {
	task                  Task
	state                 state
	cpu, decision         uint64
	fault                 Fault
	seen, required, value uint64
	attempt               Resume
}
type Plan struct {
	principal, session uint64
	closed             bool
	key                Key
	cpus, count, last  uint64
	lanes              [CPUs]uint64
	threads            [Tasks]slot
	stopping           bool
}

func (p *Plan) Init(key Key, n uint64) Status {
	if p.key.Instance != 0 || key.Instance == 0 || key.Generation == 0 || n == 0 || n > CPUs {
		return Denied
	}
	p.key, p.cpus = key, n
	return OK
}

// Register accepts the identity and initial CPU from a committed 0520.
func (p *Plan) Register(t Task, cpu uint64) Status {
	if !sameKey(t.Key, p.key) || t.ID == 0 || t.Thread == 0 || cpu >= p.cpus || p.stopping {
		return Denied
	}
	if p.count == Tasks {
		return Exhausted
	}
	for i := uint64(0); i < p.count; i++ {
		s := &p.threads[i]
		if t.Thread == s.task.Thread || t.ID == s.task.ID {
			return Stale
		}
	}
	p.threads[p.count] = slot{task: t, cpu: cpu}
	p.count++
	return OK
}
func (p *Plan) lookup(t Task) *slot {
	if !sameKey(t.Key, p.key) {
		return nil
	}
	for i := uint64(0); i < p.count; i++ {
		if sameTask(p.threads[i].task, t) {
			return &p.threads[i]
		}
	}
	return nil
}
func (p *Plan) Select(t Task, cpu uint64) (Permit, Status) {
	s := p.lookup(t)
	if s == nil {
		return Permit{}, Stale
	}
	if p.stopping || s.cpu != cpu {
		return Permit{}, Denied
	}
	if s.state != ready || p.lanes[cpu] != 0 && p.lanes[cpu] != t.Thread {
		return Permit{}, Busy
	}
	if p.last == ^uint64(0) {
		return Permit{}, Exhausted
	}
	p.last++
	s.decision = p.last
	s.state = executing
	p.lanes[cpu] = t.Thread
	return Permit{t, cpu, p.last}, OK
}

// Return follows an actual off-stack acknowledgment. On a fault, owner
// comes from the authenticated 0610 receiver and need not identify the
// task's former CPU. A timer return retains the selected task's home.
func (p *Plan) Return(d Permit, owner, id, work uint64) (Fault, Status) {
	s := p.lookup(d.Task)
	if s == nil || s.state != executing || s.cpu != d.CPU || s.decision != d.Decision {
		return Fault{}, Stale
	}
	if id == 0 {
		if owner|work != 0 {
			return Fault{}, Denied
		}
		s.state = ready
	} else {
		if owner == 0 || work == 0 || id <= s.fault.ID {
			return Fault{}, Stale
		}
		for i := uint64(0); i < p.count; i++ {
			if p.threads[i].fault.ID == id {
				return Fault{}, Stale
			}
		}
		s.fault = Fault{d.Task, id, owner}
		s.seen, s.required, s.value = work, work, 0
		s.state = taken
	}
	if id == 0 {
		// A budget interrupt ends only the physical permit. Do not
		// infer a guest scheduling decision from the interrupt.
		return Fault{}, OK
	}
	p.lanes[d.CPU] = 0
	return s.fault, OK
}
func (p *Plan) pending(f Fault) *slot {
	s := p.lookup(f.Task)
	if s == nil || !sameFault(s.fault, f) || (s.state != taken && s.state != resuming) {
		return nil
	}
	return s
}

// Complete transfers ownership of the saved result once. Later callbacks
// must dispose of their own result, never overwrite or reissue this one.
func (p *Plan) Complete(f Fault, value uint64) Status {
	s := p.pending(f)
	if s == nil || s.value != 0 || s.state != taken {
		return Stale
	}
	if value == 0 {
		return Denied
	}
	s.value = value
	return OK
}
func (p *Plan) Prepare(f Fault, subject uint64) (Resume, Status) {
	s := p.pending(f)
	if s == nil {
		return Resume{}, Stale
	}
	if subject != f.Owner {
		return Resume{}, Denied
	}
	if s.state != taken || s.seen != s.required || s.value == 0 && !p.stopping {
		return Resume{}, Busy
	}
	s.attempt = Resume{f, s.value, s.seen, p.stopping}
	s.state = resuming
	return s.attempt, OK
}

// Again records 0613 AGAIN. Advancing without a 0614 snapshot is forbidden.
func (p *Plan) Again(r Resume, latest uint64) Status {
	s := p.pending(r.Fault)
	if s == nil || s.state != resuming || !sameResume(s.attempt, r) || latest <= s.seen || r.Terminate {
		return Stale
	}
	s.required = latest
	s.state = taken
	return OK
}
func (p *Plan) Refresh(f Fault, subject, work uint64) Status {
	s := p.pending(f)
	if s == nil || s.state != taken || work < s.required || s.seen == s.required {
		return Stale
	}
	if subject != f.Owner {
		return Denied
	}
	s.seen, s.required = work, work
	return OK
}

// Commit follows successful 0613. A stop racing the submission prevents
// new admissions but still needs the corresponding 0523/0526 evidence.
func (p *Plan) Commit(r Resume) Status {
	s := p.pending(r.Fault)
	if s == nil || s.state != resuming || !sameResume(s.attempt, r) {
		return Stale
	}
	s.state = ready
	if r.Terminate {
		s.state = exited
	}
	s.value = 0
	s.attempt = Resume{}
	return OK
}

// Stopped is reported only after 0523 Finish, with the original fault
// already settled. Exit also accepts a supervisor's verified 0526 Finish.
func (p *Plan) Stopped(t Task) Status {
	s := p.lookup(t)
	if s == nil {
		return Stale
	}
	if s.state != ready {
		return Busy
	}
	if p.lanes[s.cpu] == t.Thread {
		p.lanes[s.cpu] = 0
	}
	s.state = stopped
	return OK
}
func (p *Plan) Exit(t Task) Status {
	s := p.lookup(t)
	if s == nil || s.state == exited {
		return Stale
	}
	if s.state == executing || s.state == resuming {
		return Busy
	}
	if p.lanes[s.cpu] == t.Thread {
		p.lanes[s.cpu] = 0
	}
	s.state = exited
	s.value = 0
	return OK
}

// Moved follows 0524 Finish and Ready on the new CPU.
func (p *Plan) Moved(t Task, from, to uint64) Status {
	s := p.lookup(t)
	if s == nil || s.cpu != from {
		return Stale
	}
	if p.stopping || to >= p.cpus || to == from {
		return Denied
	}
	if s.state != stopped {
		return Busy
	}
	s.cpu = to
	s.state = ready
	return OK
}
func (p *Plan) Stop(k Key) Status {
	if !sameKey(k, p.key) || k.Instance == 0 {
		return Stale
	}
	p.stopping = true
	return OK
}

// The trusted fault receivers may be retired only after this predicate.
func (p *Plan) Drained() bool {
	if !p.stopping {
		return false
	}
	for i := uint64(0); i < p.count; i++ {
		if p.threads[i].state != exited {
			return false
		}
	}
	return true
}

// Scalar comparison does not require a general language runtime helper
// on the reserved stack.
func sameKey(a, b Key) bool   { return a.Instance == b.Instance && a.Generation == b.Generation }
func sameTask(a, b Task) bool { return sameKey(a.Key, b.Key) && a.ID == b.ID && a.Thread == b.Thread }
func sameFault(a, b Fault) bool {
	return sameTask(a.Task, b.Task) && a.Owner == b.Owner && a.ID == b.ID
}
func sameResume(a, b Resume) bool {
	return sameFault(a.Fault, b.Fault) && a.Seen == b.Seen && a.Value == b.Value && a.Terminate == b.Terminate
}
