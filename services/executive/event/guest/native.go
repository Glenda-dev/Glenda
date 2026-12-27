package guest

// A runtime-private one-slot Port. Each owner is authenticated by the native
// dispatcher. No application operation can choose a provider or forge a
// completion. Logical handles and claim IDs do not wrap within a boot.
type privatePort struct {
	task, owner, epoch, serial, target, phase, claim, lastAck uint64
	handle                                                    uint64
	cancelled, closed                                         bool
}

var ports [128]privatePort
var lastClaim uint64

func private(op uint64, p *[512]uint64) int64 {
	task, tid := p[21], p[34]
	if task == 0 || tid == 0 {
		return -2
	}
	id, a, b, c := p[4], p[5], p[6], p[7]
	if op == 80 {
		if id != 1 {
			return -5
		}
		for i := range ports {
			q := &ports[i]
			if q.task == 0 || q.closed {
				next := uint64(0x10000 + i)
				if q.handle != 0 {
					next = q.handle + uint64(len(ports))
				}
				if next >= 0x80000000 {
					continue
				}
				*q = privatePort{task: task, owner: tid, handle: next}
				return int64(next)
			}
		}
		return -5
	}
	if op == 88 { // Authenticated owner departure, not an application method.
		for i := range ports {
			q := &ports[i]
			if q.task == task && q.owner == tid {
				// The authenticated departure path has stopped this
				// owner and detached its result references. Preserve the
				// handle generation and retire even outstanding claims.
				*q = privatePort{task: task, owner: tid, handle: q.handle, closed: true}
			}
		}
		return 0
	}
	if id < 0x10000 || id >= 0x80000000 {
		return -3
	}
	q := &ports[(id-0x10000)%uint64(len(ports))]
	if q.handle != id {
		return -3
	}
	if task != q.task || (op != 82 && tid != q.owner) {
		return -2
	}
	if q.closed {
		return -6
	}
	switch op {
	case 81: // Reserve. Only the authenticated provider can enter this method.
		if a == 0 || b == 0 || c == 0 {
			return -1
		}
		if q.phase == 2 || q.phase == 3 {
			return -9
		}
		q.epoch, q.serial, q.target, q.phase, q.claim, q.cancelled = a, b, c, 2, 0, false
	case 82: // Publish after both the terminal fact and result bytes are stable.
		if q.epoch != a || q.serial != b || q.target != c {
			return -10
		}
		if q.phase == 3 && !q.cancelled {
			return 0
		}
		if q.phase != 2 {
			return -11
		}
		q.phase = 3
	case 83:
		if a != 0 && !q.ack(a) {
			return -10
		}
		if q.claim != 0 {
			return -10
		}
		if q.phase != 3 {
			return -7
		}
		if lastClaim == ^uint64(0) {
			return -5
		}
		lastClaim++
		q.claim = lastClaim
		p[8], p[9], p[10], p[11], p[12], p[13], p[14], p[15] = q.claim, 1, q.epoch, q.serial, 0, 2, 1, 0
		if q.cancelled {
			p[13], p[14] = 2|0xfffffff300000000, 0
		}
	case 84:
		if !q.ack(a) {
			return -10
		}
	case 85, 86:
		if q.epoch != a || q.serial != b || a == 0 || b == 0 {
			return -3
		}
		if op == 85 {
			return int64(q.phase)
		}
		if q.cancelled {
			return 0
		}
		if q.phase != 2 {
			return -11
		}
		q.cancelled = true
		q.phase = 3
	case 87:
		if q.phase == 2 || q.phase == 3 {
			return -10
		}
		q.closed = true
	default:
		return -4
	}
	return 0
}
func (q *privatePort) ack(id uint64) bool {
	if id == 0 {
		return false
	}
	if id == q.lastAck {
		return true
	}
	if id != q.claim || q.phase != 3 {
		return false
	}
	q.lastAck, q.claim, q.phase = id, 0, 4
	return true
}
