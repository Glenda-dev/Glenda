//go:build glendaguest

// Package guest implements the Linux personality as a resident service.
// All syscall numbers, register conventions and Linux
// layouts stay here. The host supplies stopped contexts and checked copies.
package guest

import "unsafe"

//go:linkname invoke glenda_gate
func invoke(gate, h, op, a, b, c, d uint64) uint64

type page [512]uint64

func (p *page) call(h, op, a, b, c, d uint64) int64 {
	return int64(invoke(p[0], h, op, a, b, c, d))
}
func (p *page) core(op, a, b, c, d uint64) int64 { return p.call(0, op, a, b, c, d) }
func (p *page) files(op, a, b, c, d uint64) int64 {
	// Write and sendmsg carry the sending thread group's PID, not the TID.
	if (op == 4 || op == 44 || op == 58) && p[21] < uint64(len(tasks)) {
		p[18] = p.getpid(&tasks[p[21]])
	}
	return p.call(9, op, a, b, c, d)
}
func (p *page) copyin(user, off, size uint64) int64  { return p.core(5, user, off, size, 0) }
func (p *page) copyout(user, off, size uint64) int64 { return p.core(4, user, off, size, 0) }
func (p *page) get(i uint64) byte                    { return elfAt(uintptr(p[2])).get(i) }
func (p *page) put(i uint64, b byte)                 { elfAt(uintptr(p[2])).put(i, b) }
func (p *page) word(i uint64) uint64 {
	var v uint64
	for j := uint64(0); j < 8; j++ {
		v |= uint64(p.get(i+j)) << (8 * j)
	}
	return v
}
func (p *page) set(i, v uint64) {
	for j := uint64(0); j < 8; j++ {
		p.put(i+j, byte(v>>(8*j)))
	}
}
func (p *page) zero(n uint64) {
	for i := uint64(0); i < n; i++ {
		p.put(i, 0)
	}
}
func (p *page) text(off uint64, s string) {
	for i := 0; i < len(s); i++ {
		p.put(off+uint64(i), s[i])
	}
}
func (p *page) path(user uint64) int64 {
	return p.cstring(user, 4096, -36)
}

// The byte limit includes the NUL. Stop before the next page on a match,
// even if a later page in the allowed range has no accessible mapping.
func (p *page) cstring(user, limit uint64, tooLong int64) int64 {
	for i := uint64(0); i < limit; {
		n := elfPage - ((user + i) & (elfPage - 1))
		if n > limit-i {
			n = limit - i
		}
		if p.copyin(user+i, i, n) < 0 {
			return -14
		}
		for end := i + n; i < end; i++ {
			if p.get(i) == 0 {
				return int64(i)
			}
		}
	}
	return tooLong
}

const (
	stackTop  = 0x3fff000000
	stackSize = 2 << 20
	argArea   = 256 << 10
	heapStart = 0x10000000
	mmapStart = 0x80000000
	atCwd     = ^uint64(99)
)

type task struct {
	flushTicket                                                    uint64
	affinity                                                       cpuSet
	peerReady, privateBarrier                                      bool
	rseq                                                           rseqState
	fifoEpoch                                                      uint64
	fifoPending                                                    bool
	filter                                                         uint32
	sessionRing                                                    int32
	usage                                                          accounting
	leader, tgid                                                   uint64
	exiting                                                        bool
	exitCode                                                       uint64
	futexAddr, futexMask                                           uint64
	awoken, futexShared                                            bool
	aioWait, aioDone                                               uint64
	ringWait, ringDone                                             uint64
	childEpoch, waitTarget, waitFlags, ioCount                     uint64
	name                                                           [16]byte
	capBound                                                       uint64
	noNewPrivs                                                     bool
	shutdown                                                       bool
	groupCount                                                     uint64
	groups                                                         [64]uint64
	soft, hard                                                     [16]uint64
	active, blocked, returning, replace                            bool
	parent, waitnr, deadline, setTid, clearTid, alarm, alarmPeriod uint64
	altStack, altSize, savedMask                                   uint64
	hasMask                                                        bool
	suid, sgid                                                     uint64
	brk, mmap, tid, robust                                         uint64
	uid, gid, euid, egid, mask                                     uint64
	sigmask                                                        uint64
	actions                                                        [65][4]uint64
	started                                                        bool
}

var tasks [65]task
var traceAll, traceDiagnostics bool

// argreg returns the syscall result register. On AMD64 the first argument is separate.
func (p *page) argreg() uint64 {
	if p[1] == 62 {
		return xAX
	}
	if p[1] == 183 {
		return 32
	}
	if p[1] == 258 {
		return 36
	}
	return 42
}

func (p *page) trace(id, a, b, c uint64) {
	if traceAll || traceDiagnostics && (id < 1000 || p[21] == 1 && id <= 1003) {
		p.core(11, id, a, b, c)
	}
}

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	return p.timedEntry(op)
}

func (p *page) enter(op uint64) uint64 {
	t := &tasks[p[21]]
	switch op {
	case 1:
		if p.proc(1, 0, p.now()/10000000, 0, 0) != 1 {
			return ^uint64(4)
		}
		t.active = true
		t.sessionRing = firstSessionRing
		t.capBound = 1<<0 | 1<<1 | 1<<3 | 1<<4 | 1<<5 | 1<<6 | 1<<7 | 1<<10 | 1<<12 | 1<<14 | 1<<18 | 1<<21 | 1<<22 | 1<<23 | 1<<26 | 1<<27
		const traceFile = "/etc/glenda.trace"
		p.text(0, traceFile)
		traceAll = p.call(4, 19, 2, 0, uint64(len(traceFile)), 0) == 4 && p[11] == 0 && p[9]&0022 == 0 && p.word(0)&0xffffffff == 0x0a6c6c61
		traceAll = traceAll || p.core(20, 8, 0, 0, 0) == 1
		traceDiagnostics = p.core(20, 10, 0, 0, 0) == 1
		t.mask = 022
		t.limits()
		p.credentials(t)
		return uint64(p.initial())
	case 2:
		return p.trap(t)
	case 3:
		return p.schedule()
	case 4:
		sig := uint64(11)
		if p[7] != 0 {
			sig = 4
		}
		if t.sigmask&(1<<(sig-1)) != 0 || t.shared().actions[sig][0] < 2 {
			return p.exit(t, sig)
		}
		return p.handler(t, sig, 0, p[4])
	}
	return ^uint64(37)
}

func (p *page) credentials(t *task) {
	p[26], p[27], p[28], p[29], p[30] = t.uid, t.gid, t.euid, t.egid, t.mask
	p[160] = t.groupCount
	for i := uint64(0); i < t.groupCount && i < 64; i++ {
		p[161+i] = t.groups[i]
	}
}

func (p *page) trap(t *task) uint64 {
	p.credentials(t)
	i, n := p.argreg(), p[40]
	if p[1] == 243 {
		n = p[49]
	} else if p[1] == 258 {
		n = p[43]
	}
	a, b, c, d, e, f := p[i], p[i+1], p[i+2], p[i+3], p[i+4], p[i+5]
	raw, first, second := n, a, b
	if p[1] == 62 {
		raw, first, second = p[xAX], p[xDI], p[xSI]
	}
	if t.filter != 0 {
		if rc, done := p.filterCall(t, raw); done {
			return rc
		}
	}
	if p[1] == 62 {
		x := decodeX86(raw, first, second, p[xDX], p[x10], p[x8], p[x9])
		n, a, b, c, d, e, f = x.n, x.a, x.b, x.c, x.d, x.e, x.f
	}
	if !t.started {
		p.trace(1000, raw, p[64], p[65])
		t.started = true
	}
	if n == 93 {
		return p.exitOne(t, (a&255)<<8)
	}
	if n == 94 {
		return p.exit(t, (a&255)<<8)
	}
	t.blocked = false
	var v int64
	if p[1] == 62 && n >= x86Legacy {
		v = p.x86Special(t, n-x86Legacy, a, b, c, d, e)
	} else {
		v = p.syscall(t, n, a, b, c, d, e, f)
	}
	if t.flushTicket != 0 {
		// The syscall PC is already committed. Only the task selected by
		// schedule can collect this ticket and publish its result.
		t.peerReady = false
		t.waitnr, t.deadline = 0, 0
		p[i] = ^uint64(4)
		// Yield the first choice to another runnable thread. If this
		// is the sole runnable task, join directly without polling.
		p[494] = p[21]
		return p.schedule()
	}
	if waiting != 0 && v >= 0 {
		notifyIO(n)
	}
	if t.shutdown {
		if p[21] != 1 && p.core(17, 1, 0, 0, 0) < 0 {
			return ^uint64(4)
		}
		return p.exit(&tasks[1], 0)
	}
	if v == -11 && (n >= 63 && n <= 66 || (n == 286 || n == 287) && d == ^uint64(0)) && p.files(11, a, 3, 0, 0)&0x800 == 0 {
		v = p.parkIO(t, a, n == 64 || n == 66 || n == 287)
	}
	if t.blocked {
		if traceAll && t.waitnr != n {
			p.trace(1013, raw, p[22], t.deadline)
		}
		t.waitnr = n
		if p[1] == 62 {
			p[64] -= 2
		} else {
			p[64] -= 4
		}
		return p.schedule()
	}
	t.waitnr = 0
	t.deadline = 0
	if traceAll || v == -38 {
		p.trace(raw, first, second, uint64(v))
	}
	if t.returning || t.replace {
		t.returning = false
		t.replace = false
	} else {
		p[i] = uint64(v)
	}
	if !t.active {
		return 0
	}
	// Give a newly eligible waiter a chance to run alongside the waker.
	// Bounded rounds may also rotate a single remaining permit.
	if n == 98 && v > 0 && p.wakeReady() {
		return p.schedule()
	}
	if n == 124 || n == 220 || n == 435 && v > 0 {
		return p.schedule()
	}
	return p.signals(t)
}
