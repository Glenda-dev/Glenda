package guest

// Native users enter through the same namespace as SIGIO and child-exit
// notifications. Only the execution adapter knows the bound logical TID.
type signalAction struct{ handler, flags, restore, mask uint64 }
type signalThread struct {
	owner, mask, saved, pending, serial uint64
	delivery                            [4]uint64
	selected                            signalAction
	suspended, taken                    bool
}

var actions [65][65]signalAction
var signalThreads [65]signalThread
var nextDelivery uint64

const unmaskable = 1<<8 | 1<<18

func (s *namespace) native(op uint64, p *[512]uint64) int64 {
	slot, tid := p[21], p[34]
	a, b, c, d := p[4], p[5], p[6], p[7]
	if slot == 0 || slot > 64 || tid == 0 || tid > 64 {
		return -22
	}
	t := &s.procs[slot]
	th := &signalThreads[tid]
	if op == 80 {
		if slot != 1 || tid != 1 {
			return -22
		}
		if r := s.dispatch(1, p); r < 0 {
			return r
		}
		t.uid, t.gid, t.euid, t.egid = p[26], p[27], p[28], p[29]
		*th = signalThread{owner: slot}
		return 0
	}
	if t.state != live || th.owner != slot {
		return -3
	}
	switch op {
	case 81: // New logical thread, or an unpublished single-threaded child.
		if a == 0 || a > 64 || b == 0 || b > 64 || signalThreads[b].owner != 0 {
			return -22
		}
		if a != slot {
			if a == 1 || s.procs[a].state != none || s.find(a) != nil {
				return -11
			}
			child := &s.procs[a]
			s.masks.valid = false
			*child = process{state: live, pid: a, ppid: t.pid, creator: t.pid, pgid: t.pgid, sid: t.sid, exit: 17, uid: t.uid, gid: t.gid, euid: t.euid, egid: t.egid}
			actions[a] = actions[slot]
		}
		signalThreads[b] = signalThread{owner: a, mask: th.mask}
		return 0
	case 82:
		*th = signalThread{}
		return 0
	case 83: // action snapshot and optional replacement
		if a == 0 || a > 64 || b > 1 || b == 1 && (a == 9 || a == 19) {
			return -22
		}
		old := actions[slot][a]
		if b == 1 {
			act := signalAction{p[8], p[9], p[10], p[11] &^ uint64(unmaskable)}
			actions[slot][a] = act
			if act.handler == 1 {
				bit := uint64(1) << (a - 1)
				s.setPending(t, t.pending&^bit)
				for i := range signalThreads {
					if signalThreads[i].owner == slot {
						signalThreads[i].pending &^= bit
					}
				}
			}
		}
		p[8], p[9], p[10], p[11] = old.handler, old.flags, old.restore, old.mask
		return 0
	case 84:
		p[8] = th.mask
		if b == 0 {
			return 0
		}
		c &^= unmaskable
		switch a {
		case 0:
			th.mask |= c
		case 1:
			th.mask &^= c
		case 2:
			th.mask = c
		default:
			return -22
		}
		return 0
	case 85:
		if c > 64 {
			return -22
		}
		if d == 0 {
			return s.send(t, int64(int32(a)), c, false)
		}
		if d != 2 || a != slot || b == 0 || b > 64 || signalThreads[b].owner != slot {
			return -3
		}
		if c != 0 && actions[slot][c].handler != 1 {
			signalThreads[b].pending |= uint64(1) << (c - 1)
		}
		return 0
	case 86: // Atomically exchange mask and begin suspend.
		if th.suspended || th.serial != 0 {
			return -16
		}
		th.saved, th.mask, th.suspended = th.mask, a&^uint64(unmaskable), true
		return 0
	case 87:
		if th.serial == 0 {
			ready := (t.pending | th.pending) &^ th.mask
			for sig := uint64(1); sig <= 64 && ready != 0; sig++ {
				bit := uint64(1) << (sig - 1)
				if ready&bit == 0 {
					continue
				}
				action := actions[slot][sig]
				serial := nextDelivery + 1
				if s.deliveryLane != 0 && serial&1 != s.deliveryLane-1 {
					serial++
				}
				if serial <= nextDelivery {
					return -11
				}
				origin, sender := t.origin[sig], t.senders[sig]
				if th.pending&bit != 0 {
					th.pending &^= bit
					origin, sender = signalOrigin{uid: uint32(t.uid), code: ^uint32(5)}, t.pid
				} else {
					s.setPending(t, t.pending&^bit)
				}
				if action.handler == 1 || action.handler == 0 && (sig == 17 || sig == 18 || sig == 23 || sig == 28) {
					continue
				}
				nextDelivery = serial
				th.serial, th.selected = nextDelivery, action
				if !th.suspended {
					th.saved = th.mask
				}
				th.mask |= action.mask
				if action.flags&0x40000000 == 0 {
					th.mask |= bit
				}
				if action.flags&0x80000000 != 0 {
					actions[slot][sig] = signalAction{}
				}
				th.delivery = [4]uint64{th.serial, sig | uint64(origin.code)<<32, sender | uint64(origin.uid)<<32, uint64(origin.status)}
				break
			}
		}
		if th.serial == 0 || th.taken {
			return 0
		}
		p[8], p[9], p[10], p[11] = th.delivery[1]&0xffffffff, th.selected.handler, th.selected.flags, th.delivery[2]&0xffffffff
		return 1
	case 88:
		if th.serial == 0 || th.taken {
			return -11
		}
		th.taken = true
		for i := 0; i < 4; i++ {
			p[8+i] = th.delivery[i]
		}
		return 0
	case 89:
		if !th.taken || a != th.serial {
			return -116
		}
		th.mask, th.serial, th.taken, th.suspended = th.saved, 0, false, false
		return 0
	case 92:
		if !th.suspended || th.serial != 0 {
			return -16
		}
		th.mask, th.suspended = th.saved, false
		return 0
	case 91:
		if th.serial != 0 && !th.taken {
			return -16
		}
		for i := range actions[slot] {
			if actions[slot][i].handler != 1 {
				actions[slot][i] = signalAction{}
			}
		}
		*th = signalThread{owner: slot, mask: th.mask, pending: th.pending}
		t.exec = true
		return 0
	case 90:
		p[8] = (th.pending | t.pending) & th.mask
		return 0
	}
	return -38
}
