package linux

import (
	"context"
	"errors"
	"strings"

	linuxabi "glenda/interfaces/linux"
)

var (
	ErrMatrix   = errors.New("invalid Linux syscall matrix")
	ErrProtocol = errors.New("invalid Unix service completion")
)

// Route is a policy record, independent of actual implementation status.
type Route struct{ Name, Policy, Method string }

// Table contains only allocated numbers. Construct once per environment and
// share read-only. The 6.18 profile excludes later additions 470 and 471.
type Table struct {
	machine Machine
	entries map[uint64]Route
}

func NewTable(machine Machine) (*Table, error) {
	if machine != AMD64 && machine != ARM64 && machine != RV64 {
		return nil, ErrMachine
	}
	t := &Table{machine: machine, entries: make(map[uint64]Route, 327)}
	_, rows, ok := strings.Cut(linuxabi.Matrix(), "\n")
	if !ok {
		return nil, ErrMatrix
	}
	for line := range strings.SplitSeq(strings.TrimSuffix(rows, "\n"), "\n") {
		fields := strings.Split(line, "\t")
		if len(fields) != 8 {
			return nil, ErrMatrix
		}
		number, policy := fields[2], fields[6]
		if machine == AMD64 {
			number, policy = fields[1], fields[5]
		} else if machine == RV64 {
			number = fields[3]
		}
		if number == "-" {
			continue
		}
		if number == "" || len(number) > 3 {
			return nil, ErrMatrix
		}
		var nr uint64
		for _, b := range number {
			if b < '0' || b > '9' {
				return nil, ErrMatrix
			}
			nr = nr*10 + uint64(b-'0')
		}
		if nr == 470 || nr == 471 {
			continue
		}
		if nr > 469 || t.entries[nr].Name != "" || fields[0] == "" || policy == "-" {
			return nil, ErrMatrix
		}
		// The RV kexec_file_load contract needs a separate UAPI decision.
		if machine == RV64 && nr == 294 {
			policy = "unresolved"
		}
		t.entries[nr] = Route{fields[0], policy, fields[7]}
	}
	if machine == RV64 {
		t.entries[258] = Route{"riscv_hwprobe", "architecture", ""}
		t.entries[259] = Route{"riscv_flush_icache", "architecture", ""}
	}
	if len(t.entries) != 383 && machine == AMD64 || len(t.entries) != 325 && machine == ARM64 || len(t.entries) != 326 && machine == RV64 {
		return nil, ErrMatrix
	}
	return t, nil
}

func (t *Table) Lookup(number uint64) (Route, bool) { r, ok := t.entries[number]; return r, ok }

// Registers uses architectural integer register indices (AMD64 hardware order, X0..X30 or x0..x31).
// Decode only after accepting a bound 0610 trap and applying task filters.
type Registers [32]uint64

type Call struct {
	Number uint64
	Args   [6]uint64
}

func (t *Table) Decode(reg Registers) Call {
	var c Call
	if t.machine == AMD64 {
		c.Number = reg[0]
		c.Args = [6]uint64{reg[7], reg[6], reg[2], reg[10], reg[8], reg[9]}
	} else if t.machine == ARM64 {
		c.Number = reg[8]
		copy(c.Args[:], reg[:6])
	} else {
		c.Number = reg[17]
		copy(c.Args[:], reg[10:16])
	}
	return c
}

// Request holds local decoded arguments in Unix method order. The session
// adapter must use generated bindings and authenticate the original task.
// Signed narrow fields are sign extended. Addresses are never dereferenced.
type Request struct {
	Method string
	Words  [6]uint64
}

// Session is a local adapter bound to one authorized task and generation.
// Invoke returns a completed value or positive UnixError. A transport failure
// is an error and may have effects; never resubmit it automatically.
// Missing records one controlled event and must not call the host.
type Session interface {
	HasRootCapability(string) bool
	Missing(number uint64, name string)
	Invoke(context.Context, Request) (value uint64, errno uint32, err error)
}

// Pending belongs to the sole trap owner. Keep it across 0613 AGAIN and 0614
// rechecks. Never copy it, share it concurrently or reuse it for a new stop.
type Pending struct {
	done   bool
	result int64
	err    error
}

// Complete caches both success and uncertain failures. An error forbids a
// normal resume until the original owner has resolved the failure.
func (p *Pending) Complete(ctx context.Context, t *Table, c Call, s Session) (int64, error) {
	if !p.done {
		p.done = true
		p.result, p.err = t.dispatch(ctx, c, s)
	}
	return p.result, p.err
}

func (t *Table) dispatch(ctx context.Context, c Call, s Session) (int64, error) {
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	r := t.entries[c.Number]
	switch r.Policy {
	case "E/EPERM":
		return -1, nil
	case "E/EACCES":
		return -13, nil
	case "E/EOPNOTSUPP":
		return -95, nil
	case "E/ENOSYS":
		return -38, nil
	case "E+EPERM":
		s.Missing(c.Number, r.Name)
		return -1, nil
	case "E+ENODEV":
		s.Missing(c.Number, r.Name)
		return -19, nil
	case "F", "P":
		q, handled, reject := request(r, c.Args)
		if reject != 0 {
			return reject, nil
		}
		if handled {
			value, errno, err := s.Invoke(ctx, q)
			if err != nil {
				return 0, err
			}
			if errno > 133 || errno == 41 || errno == 58 || errno != 0 && value != 0 {
				return 0, ErrProtocol
			}
			if errno != 0 {
				return -int64(errno), nil
			}
			if !validResult(q, value) {
				return 0, ErrProtocol
			}
			return int64(value), nil
		}
	default:
		if cap, ok := strings.CutPrefix(r.Policy, "C/"); ok && !s.HasRootCapability(cap) {
			return -1, nil
		}
	}
	s.Missing(c.Number, r.Name)
	return -38, nil
}

func signed(v uint64) uint64 { return uint64(int64(int32(v))) }
func request(r Route, a [6]uint64) (Request, bool, int64) {
	q := Request{Method: r.Method}
	switch r.Name {
	case "getpid", "getuid": // selector zero
	case "gettid", "geteuid":
		q.Words[0] = 1
	case "getppid", "getgid":
		q.Words[0] = 2
	case "getegid":
		q.Words[0] = 3
	case "uname", "set_tid_address", "brk":
		q.Words[0] = a[0]
	case "close":
		q.Words[0] = signed(a[0])
	case "lseek":
		q.Words = [6]uint64{signed(a[0]), a[1], signed(a[2])}
	case "read", "write":
		if a[2] > 1<<63-1 {
			return q, false, -22
		}
		q.Words = [6]uint64{signed(a[0]), a[1], min(a[2], 0x7ffff000)}
	case "readv", "writev":
		if a[2] > 1024 {
			return q, false, -22
		}
		q.Words = [6]uint64{signed(a[0]), a[1], a[2]}
		if r.Name == "writev" {
			q.Words[5] = 1
		}
	case "mmap", "mprotect":
		if a[2]&6 == 6 {
			return q, false, -13
		}
		q.Words = [6]uint64{a[0], a[1], uint64(uint32(a[2]))}
		if r.Name == "mmap" {
			if a[5]%Page != 0 {
				return q, false, -22
			}
			q.Words[3], q.Words[4], q.Words[5] = uint64(uint32(a[3])), signed(a[4]), a[5]
		}
	case "munmap":
		q.Words[0], q.Words[1] = a[0], a[1]
	case "clock_gettime", "clock_getres":
		q.Words = [6]uint64{signed(a[0]), a[1], 0, 2}
		if r.Name == "clock_getres" {
			q.Words[3] = 3
		}
	case "gettimeofday":
		q.Words = [6]uint64{0, a[0], a[1], 1}
	default:
		return q, false, 0
	}
	return q, true, 0
}

func validResult(q Request, v uint64) bool {
	switch q.Method {
	case "P1":
		return v < 1<<31 && (v != 0 || q.Words[0] == 2)
	case "P38":
		return v > 0 && v < 1<<31
	case "P11":
		return v < 1<<32
	case "F1", "F2":
		return v <= q.Words[2]
	case "F11":
		return v <= 0x7ffff000
	case "F8":
		return v < 1<<63
	case "M1":
		return v >= Page && v < UserLimit && v%Page == 0 && q.Words[1] <= UserLimit-v
	case "M4":
		return v < UserLimit
	case "C1", "M2", "M3", "F4", "P44":
		return v == 0
	}
	return false
}
