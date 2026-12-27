package guest

// Capture credentials before a sender exits, changes uid or is reaped.
type signalOrigin struct{ uid, code, status uint32 }

func (s *namespace) origin(sig, sender uint64) signalOrigin {
	var src signalOrigin
	if sender == 0 {
		src.code = 128 // SI_KERNEL
		return src
	}
	if v := s.find(sender); v != nil {
		src.uid = uint32(v.uid)
		if sig == 17 {
			switch {
			case v.state == zombie && v.status&127 == 0:
				src.code, src.status = 1, uint32(v.status>>8)&255
			case v.state == zombie:
				src.code, src.status = 2, uint32(v.status)&127
				if v.status&128 != 0 {
					src.code = 3
				}
			case v.state == stopped:
				src.code, src.status = 5, uint32(v.status>>8)&255
			case v.status == 65535 && v.changed:
				src.code, src.status = 6, 18
			}
		}
	}
	return src
}

// The wait service may recheck a suspended task, but cannot dequeue
// its signals. The consuming path always uses the dispatcher-selected slot.
func (s *namespace) fdSignal(slot, waiter, mask, consume uint64, p *[512]uint64) int64 {
	if consume > 1 || consume != 0 && waiter != 0 || waiter >= uint64(len(s.procs)) {
		return -22
	}
	if waiter != 0 {
		slot = waiter
	}
	t := &s.procs[slot]
	ready := t.pending & mask &^ ((1 << 8) | (1 << 18))
	if ready == 0 || t.state != live {
		return 0
	}
	if consume == 0 {
		return 1
	}
	for sig := uint64(1); sig <= 64; sig++ {
		bit := uint64(1) << (sig - 1)
		if ready&bit != 0 {
			s.setPending(t, t.pending&^bit)
			src := t.origin[sig]
			p[8], p[9] = t.senders[sig], uint64(src.uid)
			p[10], p[11] = uint64(src.code), uint64(src.status)
			return int64(sig)
		}
	}
	return 0
}
