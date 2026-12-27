package guest

// A descriptor is reusable as soon as Pending is visible. Preserve only
// validated scalar inputs and the immutable terminal result, never a GPA.
type resetRecord struct {
	id, seq, device, binding, action uint64
	state                            uint64
	previous                         uint32
	cancel                           bool
	status                           int64
	result                           [5]uint64
}

type resetLedger struct {
	serial, inflight uint64
	records          [khDepth]resetRecord
}

func (m *vm) deferReset(seq, id, action uint64, out []byte) int64 {
	l := &m.kh.resets
	d := &m.devices[id-1]
	if seq == 0 || l.serial == ^uint64(0) || m.kh.catalog >= ^uint64(0)-l.inflight || d.binding == ^uint64(0) {
		return -6
	}
	for i := range l.records {
		r := &l.records[i]
		if r.id != 0 {
			continue
		}
		l.serial++
		l.inflight++
		*r = resetRecord{id: l.serial, seq: seq, device: id, binding: d.binding, action: action, state: d.state, previous: d.status, status: 1}
		// Block direct kicks and the periodic input pump together.
		d.state, d.status = 4, 0
		store64(out, r.id)
		return 1
	}
	return -6
}

func (l *resetLedger) command(op uint32, id, gen, seq uint64, out []byte) int64 {
	if id == 0 || gen != khGen {
		return -4
	}
	for i := range l.records {
		r := &l.records[i]
		if r.id != id {
			continue
		}
		if r.seq != seq {
			return -4
		}
		switch op {
		case 12:
			if r.status == 1 {
				store64(out, id)
			}
			if r.status == 0 {
				for j := range r.result {
					store64(out[j*8:], r.result[j])
				}
			}
			return r.status
		case 13:
			if r.status == 1 {
				r.cancel = true
			}
			return 0
		case 14:
			if r.status == 1 {
				return -5
			}
			*r = resetRecord{}
			return 0
		}
	}
	return -4
}

// The resident owns all queue accesses under a single execution permit.
// Retire only after publishing every acceptance in this batch. A precommit
// cancellation can restore the old driver because no data I/O was issued
// while state 4 was held. A later cancellation cannot alter a final fact.
func (m *vm) settleResets(quiesce bool) bool {
	l := &m.kh.resets
	if l.inflight == 0 {
		return true
	}
	var mask, held uint64
	for i := range l.records {
		r := &l.records[i]
		if r.status != 1 {
			continue
		}
		d := &m.devices[r.device-1]
		if d.binding != r.binding || d.state != 4 {
			return false
		}
		// Let an accepted detach wait for a retained block read. Its
		// receipt stays cancellable until Yield, Leave or the read deadline.
		if !quiesce && !r.cancel && r.action == 3 && r.device == block+1 && m.deferred.generation == r.binding {
			held++
			continue
		}
		mask |= 64
		if r.cancel {
			d.state, d.status = r.state, r.previous
			r.status = -11
		} else {
			if r.device == block+1 && m.deferred.generation == d.binding {
				m.deferred.unpin()
			}
			if r.action == 2 {
				*d = device{binding: d.binding + 1, state: 1, irqSeq: 1}
			} else {
				*d = device{binding: d.binding, state: 5, irqSeq: d.irqSeq}
			}
			r.result = [5]uint64{d.state, 1, 0, d.irqSeq, d.binding}
			r.status = 0
			m.kh.catalog++
			mask |= 16
		}
		l.inflight--
	}
	if mask != 0 {
		m.publish(mask, true)
	}
	return l.inflight == held && !m.kh.sealed
}
