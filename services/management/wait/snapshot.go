package wait

import (
	"bytes"
	"encoding/binary"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
)

// Snapshot encodes only stable refs. The caller supplies the service cut,
// freezes the sources and separately transfers Port and Memory authority.
func (t *Ticket) Snapshot(now uint64) (m.Wait, []m.Interest, error) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.p.mu.Lock()
	defer t.p.mu.Unlock()
	if t.delivering {
		return m.Wait{}, nil, control.ErrAgain
	}
	c := t.c
	s := m.Wait{WaitPrefix: m.WaitPrefix{Thread: t.route.Thread, Operation: c.Operation, RouteGen: t.route.Generation, Port: t.p.id, Area: t.grant.Area.Object, AreaOffset: t.grant.Area.Offset, AreaSize: c.Size, Method: c.Method, Protocol: uint16(c.Protocol), Stage: 1, TimeMode: c.TimeMode, Time: c.Time, Clock: t.grant.Clock}}
	if t.expired(now) {
		s.TimeMode = 3
		s.Time = 0
		s.Clock = Ref{}
	} else if s.TimeMode == 1 {
		if now < t.start {
			return m.Wait{}, nil, Stale
		}
		s.Time -= now - t.start
	}
	var rows []m.Interest
	switch x := t.work.(type) {
	case *wordWork:
		if c.Method != 1 {
			return m.Wait{}, nil, control.ErrAgain
		}
		key := x.transferred
		var pos uint64
		if !key.Valid() {
			var e error
			key, pos, e = x.q.Position(x.r.Waiter)
			if e != nil {
				return m.Wait{}, nil, e
			}
		}
		if pos == 0 && !t.done {
			return m.Wait{}, nil, control.ErrAgain
		}
		detail, e := binary.Append(nil, le, key)
		if e != nil {
			return m.Wait{}, nil, e
		}
		s.Detail = le.AppendUint64(detail, pos)
	case *readyWork:
		s.Detail = bytes.Clone(c.Input)
		for _, i := range x.items {
			if i.source.Inspect == nil {
				if !t.done {
					return m.Wait{}, nil, control.ErrAgain
				}
				continue
			}
			r := i.Interest
			r.Operation = c.Operation
			if r.SourceGen == 0 {
				return m.Wait{}, nil, control.ErrAgain
			}
			rows = append(rows, r)
		}
	case *ioWork:
		s.Detail = bytes.Clone(c.Input[:16])
		s.Detail = append(s.Detail, c.Destination...)
		if x.effect > 0 {
			s.Stage = 2
		}
	default:
		return m.Wait{}, nil, control.ErrAgain
	}
	if t.done {
		s.Stage = 4
	}
	if t.saved {
		s.Stage = 5
	}
	if t.delivered {
		s.Stage = 6
	}
	return s, rows, nil
}

// Budget applies known transport and suspension cost exactly once to the
// immutable source snapshot. Absolute clocks require a trusted converter.
func Budget(s m.Wait, cost uint64, convert func(Ref, uint64) (Ref, uint64, error)) (m.Wait, error) {
	switch s.TimeMode {
	case 0, 3:
	case 1:
		if cost >= s.Time {
			s.TimeMode = 3
			s.Time = 0
		} else {
			s.Time -= cost
		}
	case 2:
		if convert == nil || !s.Clock.ID.Valid() {
			return m.Wait{}, Unsupported
		}
		domain, when, e := convert(s.Clock, s.Time)
		if e != nil {
			return m.Wait{}, e
		}
		if !domain.ID.Valid() {
			return m.Wait{}, Denied
		}
		s.Clock = domain
		s.Time = when
	default:
		return m.Wait{}, Invalid
	}
	return s, nil
}
