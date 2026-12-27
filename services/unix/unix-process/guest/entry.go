// Package guest owns one Unix PID namespace. Slots are private references
// shared with the execution and file services. PIDs survive independently
// until wait consumes the corresponding exit record.
package guest

import "unsafe"

const (
	none    = 0
	live    = 1
	stopped = 2
	zombie  = 3
)

type process struct {
	lockedPages uint64
	// The executable basename belongs to unix-files. A PR_SET_NAME override
	// belongs to this thread, survives fork and is cleared on exec.
	named                            bool
	comm                             [2]uint64
	nice                             int32
	credit                           int64
	creator, deathSignal             uint64
	gid, egid, ticks, leader         uint64
	state, pid, ppid, pgid, sid      uint64
	uid, euid, pending, exit, status uint64
	senders                          [65]uint64
	origin                           [65]signalOrigin
	exec, changed, noDump            bool
}

// The resident instance serializes calls. Only the live set and the
// zero/nonzero projections of pending and nice are cached. childEpoch
// and per-slot details always come directly from the namespace.
type scheduleMasks struct {
	runnable, pending, adjusted uint64
	valid                       bool
}

type namespace struct {
	procs                        [65]process
	next, childEpoch             uint64
	deliveryStage, deliveryFloor uint64
	deliveryLane                 uint64 // 0 local, 1 even source, 2 odd target
	masks                        scheduleMasks
}

var space namespace

func (s *namespace) scanMasks() scheduleMasks {
	m := scheduleMasks{valid: true}
	for i := 1; i < len(s.procs); i++ {
		t := &s.procs[i]
		if t.state == live {
			bit := uint64(1) << (i - 1)
			m.runnable |= bit
			if t.pending != 0 {
				m.pending |= bit
			}
			if t.nice != 0 {
				m.adjusted |= bit
			}
		}
	}
	return m
}

func (s *namespace) setPending(t *process, mask uint64) {
	if t.state == live && (t.pending == 0) != (mask == 0) {
		s.masks.valid = false
	}
	t.pending = mask
}

// Threads share an address space with the leader. An ordinary child
// inherits a copy of the policy even when created from a worker thread.
func (s *namespace) memoryOwner(t *process) *process {
	if t.leader != 0 {
		return &s.procs[t.leader]
	}
	return t
}

func (s *namespace) find(pid uint64) *process {
	if pid != 0 {
		for i := 1; i < len(s.procs); i++ {
			v := &s.procs[i]
			if v.pid == pid && v.state != none {
				return v
			}
		}
	}
	return nil
}

func (s *namespace) post(t *process, sig, sender uint64) {
	if t == nil || t.state == zombie || sig == 0 || sig > 64 {
		return
	}
	if sig == 18 || sig == 9 {
		s.setPending(t, t.pending&^(15<<18))
		if t.state == stopped {
			s.masks.valid = false
			t.state = live
			s.childEpoch++
			t.status = 65535
			t.changed = true
			s.post(s.find(t.ppid), 17, t.pid)
		}
	}
	if sig >= 19 && sig <= 22 {
		s.setPending(t, t.pending&^(1<<17))
	}
	bit := uint64(1) << (sig - 1)
	if t.pending&bit == 0 {
		t.senders[sig] = sender
		t.origin[sig] = s.origin(sig, sender)
	}
	s.setPending(t, t.pending|bit)
}

func (s *namespace) send(t *process, target int64, sig uint64, system bool) int64 {
	if sig > 64 {
		return -22
	}
	r := int64(-3)
	for i := 1; i < len(s.procs); i++ {
		v := &s.procs[i]
		if v.state == none {
			continue
		}
		match := target > 0 && v.pid == uint64(target) || target == 0 && t.pgid == v.pgid ||
			target < -1 && v.pgid == uint64(-target) || target == -1 && v.pid > 1 && v.pid != t.pid
		if system {
			match = v.pgid == uint64(target)
		}
		if !match {
			continue
		}
		if !system && t.euid != 0 && t.euid != v.uid && t.uid != v.uid && t.euid != v.euid && !(sig == 18 && t.sid == v.sid) {
			if r != 0 {
				r = -1
			}
			continue
		}
		s.post(v, sig, t.pid)
		r = 0
	}
	return r
}

func (s *namespace) wait(t *process, target int64, flags uint64, consume bool, p *[512]uint64) int64 {
	// Bits above the Linux unsigned options are internal waitid filters.
	const noExit = 1 << 32
	const groupOne = 1 << 33
	if flags&^(1|2|8|0xe0000000|noExit|groupOne) != 0 {
		return -22
	}
	if t.leader != 0 {
		t = &s.procs[t.leader]
	}
	r := int64(-10)
	for i := 1; i < len(s.procs); i++ {
		ch := &s.procs[i]
		if ch.state == none || ch.leader != 0 || ch.ppid != t.pid || (target > 0 && ch.pid != uint64(target)) ||
			target == 0 && ch.pgid != t.pgid || target < -1 && ch.pgid != uint64(-target) || flags&groupOne != 0 && ch.pgid != 1 {
			continue
		}
		if flags&1 != 0 {
			r = 0
		} else {
			r = -11
		}
		if ch.state == zombie && flags&noExit != 0 {
			continue
		}
		if ch.state != zombie && !(ch.changed && (ch.state == stopped && flags&2 != 0 || ch.state == live && flags&8 != 0)) {
			continue
		}
		pid := ch.pid
		p[8], p[9], p[10], p[11] = uint64(i), ch.status, ch.uid, ch.state
		if consume {
			ch.changed = false
			if ch.state == zombie {
				// A zombie was already excluded from the live masks.
				*ch = process{}
			}
		}
		return int64(pid)
	}
	return r
}

// Linux tracks the creating thread independently of the visible PPID.
// Consume its identity before a slot can be reused.
func (s *namespace) parentGone(t *process) {
	for i := 1; i < len(s.procs); i++ {
		ch := &s.procs[i]
		if ch.creator == t.pid && ch.state != none {
			ch.creator = 0
			s.post(ch, ch.deathSignal, t.pid)
		}
	}
}

func (s *namespace) dispatch(op uint64, p *[512]uint64) int64 {
	if p[500] == 0x31414e47 && op == 191 {
		return s.control(p)
	}
	if p[500] == 0x31414e47 && op >= 80 {
		return s.native(op, p)
	}
	slot := p[21]
	if slot == 0 || slot >= uint64(len(s.procs)) {
		return -22
	}
	t := &s.procs[slot]
	a, b, c := p[4], p[5], p[6]
	if op == 1 {
		if slot != 1 || t.pid != 0 {
			return -16
		}
		s.masks.valid = false
		*t = process{state: live, pid: 1, pgid: 1, sid: 1}
		s.next = 2
		t.ticks = b
		return 1
	}
	if t.state == none {
		return -3
	}
	switch op {
	case 2: // reserve child, return PID + private slot
		owner := slot
		if t.leader != 0 {
			owner = t.leader
		}
		if c != 0 && (c != owner || a != 0) {
			return -22
		}
		if a > 64 {
			return -22
		}
		for i := 1; i < len(s.procs); i++ {
			child := &s.procs[i]
			if child.state != none {
				continue
			}
			if s.next > 0x3fffffff {
				return -11
			}
			s.masks.valid = false
			*child = process{state: live, pid: s.next, ppid: s.procs[owner].pid, leader: c, pgid: t.pgid, sid: t.sid, uid: t.uid, euid: t.euid, exit: a, ticks: b, gid: t.gid, egid: t.egid}
			child.nice = t.nice
			child.named, child.comm = t.named, t.comm
			child.creator = t.pid
			child.noDump = s.procs[owner].noDump
			if c != 0 {
				child.creator = s.procs[owner].creator
				child.ppid = s.procs[owner].ppid
			}
			s.next++
			p[8] = uint64(i)
			return int64(child.pid)
		}
		return -11
	case 3: // cancel unpublished child
		owner := slot
		if t.leader != 0 {
			owner = t.leader
		}
		if a < 2 || a >= uint64(len(s.procs)) || s.procs[a].leader != owner && (s.procs[a].leader != 0 || s.procs[a].ppid != s.procs[owner].pid) {
			return -3
		}
		s.masks.valid = false
		s.procs[a] = process{}
		return 0
	case 22:
		switch a {
		case 1:
			if b > 64 {
				return -22
			}
			t.deathSignal = b
		case 2:
			return int64(t.deathSignal)
		case 3:
			s.parentGone(t)
		default:
			return -22
		}
		return 0
	case 21:
		return s.fdSignal(slot, a, b, c, p)
	case 20: // UnixFiles-only SIGIO with credentials saved by F_SETOWN.
		owner := s.find(a)
		if owner == nil || owner.state == zombie {
			return -3
		}
		if c != 0 && b != owner.uid && c != owner.uid && c != owner.euid {
			return -1
		}
		s.post(owner, 29, 0)
		return 0
	case 19: // Only the leader may reap a sibling without wait4.
		if a < 2 || a >= uint64(len(s.procs)) || s.procs[a].leader != slot {
			return -3
		}
		s.parentGone(&s.procs[a])
		s.masks.valid = false
		s.procs[a] = process{}
		return 0
	case 4:
		if t.leader != 0 {
			return -22
		}
		s.parentGone(t)
		t.status = a
		s.masks.valid = false
		t.state = zombie
		s.childEpoch++
		s.post(s.find(t.ppid), t.exit, t.pid)
		for i := 1; i < len(s.procs); i++ {
			ch := &s.procs[i]
			if ch.ppid == t.pid && ch.state != none {
				ch.ppid = 1
				ch.exit = 17
				if ch.state == zombie {
					s.post(&s.procs[1], 17, ch.pid)
				}
			}
		}
		return 0
	case 5:
		p[12] = s.childEpoch
		return s.wait(t, int64(int32(a)), b, c != 0, p)
	case 6:
		p[8], p[9], p[10], p[11] = t.pid, t.ppid, t.pgid, t.sid
		return int64(t.pid)
	case 7:
		for i := 1; i < len(s.procs); i++ {
			if s.procs[i].pgid == t.pid {
				return -1
			}
		}
		s.childEpoch++
		t.sid, t.pgid = t.pid, t.pid
		return int64(t.sid)
	case 8, 9, 10:
		v := t
		if a != 0 {
			v = s.find(a)
		}
		if v == nil {
			return -3
		}
		if op == 9 {
			return int64(v.pgid)
		}
		if op == 10 {
			return int64(v.sid)
		}
		if b == 0 {
			b = v.pid
		}
		if b >= 1<<31 {
			return -22
		}
		if t != v && v.ppid != t.pid {
			return -3
		}
		if t.sid != v.sid || v.pid == v.sid {
			return -1
		}
		if t != v && v.exec {
			return -13
		}
		if b != v.pid {
			found := false
			for i := 1; i < len(s.procs); i++ {
				if s.procs[i].sid == t.sid && s.procs[i].pgid == b {
					found = true
				}
			}
			if !found {
				return -1
			}
		}
		s.childEpoch++
		v.pgid = b
		return 0
	case 11:
		return s.send(t, int64(int32(a)), b, c != 0)
	case 12: // dequeue first unmasked signal
		ready := t.pending &^ a
		p[8] = t.pending
		for sig := uint64(1); ready != 0 && sig <= 64; sig++ {
			bit := uint64(1) << (sig - 1)
			if ready&bit != 0 {
				if b == 0 {
					s.setPending(t, t.pending&^bit)
				}
				p[9] = t.senders[sig]
				return int64(sig)
			}
		}
		return 0
	case 13:
		if a != 0 {
			if a >= uint64(len(s.procs)) {
				return -22
			}
			if b == 1 {
				// A scheduler probe never consumes another task's exit.
				return s.wait(&s.procs[a], int64(int32(c)), p[7], false, p)
			}
			p[10] = s.procs[a].pending
			return 0
		}
		if b == 2 {
			return s.weighted(slot, c)
		}
		if !s.masks.valid {
			s.masks = s.scanMasks()
		}
		p[8], p[9], p[12], p[13] = s.masks.runnable, s.masks.pending, s.childEpoch, s.masks.adjusted
		return 0
	case 14:
		s.masks.valid = false
		t.state = stopped
		s.childEpoch++
		t.status = a<<8 | 127
		t.changed = true
		s.post(s.find(t.ppid), 17, t.pid)
		return 0
	case 15:
		if a > 1 || t.leader != 0 {
			return -22
		}
		t.exec = true
		t.lockedPages = 0
		t.named, t.comm = false, [2]uint64{}
		t.noDump = a != 0 || t.uid != t.euid || t.gid != t.egid
		return 0
	case 16:
		if t.euid != b || t.egid != p[7] {
			t.deathSignal = 0
			s.memoryOwner(t).noDump = true
		}
		t.uid, t.euid, t.gid, t.egid = a, b, c, p[7]
		return 0
	case 18:
		if a == 0 || a >= uint64(len(s.procs)) || s.procs[a].state == none {
			return -3
		}
		v := &s.procs[a]
		p[8], p[9], p[10], p[11] = v.pid, v.ppid, v.pgid, v.sid
		p[12], p[13], p[14], p[15], p[16] = v.uid, v.gid, v.euid, v.egid, v.ticks
		p[18] = uint64(int64(v.nice))
		p[17] = s.memoryOwner(v).lockedPages << 32
		if s.memoryOwner(v).noDump {
			p[17] |= 1
		}
		if v.named {
			p[17] |= 2
		}
		return int64(v.state)
	case 27:
		if a > 1<<26 {
			return -22
		}
		s.memoryOwner(t).lockedPages = a
		return 0
	case 25:
		if b>>56 != 0 {
			return -22
		}
		t.named, t.comm = true, [2]uint64{a, b}
		return 0
	case 26:
		if a == 0 || a >= uint64(len(s.procs)) {
			return -3
		}
		v := &s.procs[a]
		if v.state == none || v.pid != b || !v.named {
			return -3
		}
		p[8], p[9] = v.comm[0], v.comm[1]
		return 0
	case 24:
		return s.priority(t, a, b, c, p[7])
	case 23:
		owner := s.memoryOwner(t)
		switch a {
		case 0:
			if owner.noDump {
				return 0
			}
			return 1
		case 1:
			if b <= 1 {
				owner.noDump = b == 0
				return 0
			}
		}
		return -22
	case 17:
		other := s.find(a)
		if other == nil || (t.euid != 0 && other.uid != t.uid) {
			return -3
		}
		p[8], p[9], p[10], p[11] = other.pid, other.ppid, other.pgid, other.sid
		for i := 1; i < len(s.procs); i++ {
			if &s.procs[i] == other {
				return int64(i)
			}
		}
	}
	return -38
}

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 {
		return ^uint64(13)
	}
	return uint64(space.dispatch(op, (*[512]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))))
}
