package nginx

import (
	"context"
	"glenda/services/management/control"
	w "glenda/services/management/wait"
)

// Pin the description once when accepting the operation. Repeated poll
// entries share a source, but ReadyStep retains their separate ordinals.
type levelSource struct {
	description *descriptor
	logical     uint32
	ask, value  uint32
	generation  uint64
}
type levelVector map[uint32]*levelSource

func interests(c w.Command) (levelVector, error) {
	high := false
	v := levelVector{}
	add := func(fd, mask uint32) error {
		if int32(fd) < 0 {
			return nil
		}
		if fd >= FirstFD+64 {
			return w.Denied
		}
		if fd >= FirstFD {
			high = true
		}
		if v[fd] == nil {
			v[fd] = &levelSource{}
		}
		v[fd].ask |= mask
		return nil
	}
	if c.Method == 1 {
		for i := 0; i < len(c.Input); i += 8 {
			if e := add(le.Uint32(c.Input[i:]), uint32(le.Uint16(c.Input[i+4:]))); e != nil {
				return nil, e
			}
		}
	} else {
		width := (c.Argument + 7) / 8
		for i, mask := range []uint32{1, 4, 2} {
			bits := c.Input[8+uint32(i)*width:]
			for fd := uint32(0); fd < c.Argument; fd++ {
				if bits[fd/8]&(1<<(fd%8)) != 0 {
					if e := add(fd, mask); e != nil {
						return nil, e
					}
				}
			}
		}
	}
	if !high {
		return nil, w.Denied
	}
	return v, nil
}

func (a *authority) captureLevels(c w.Command, pid uint64, low []byte) (levelVector, error) {
	v, err := interests(c)
	if err != nil {
		return nil, err
	}
	if err = v.refresh(low, true); err != nil {
		return nil, err
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	for fd, s := range v {
		if fd < FirstFD {
			continue
		}
		d := a.fds[fd]
		if d != nil && (d.end != nil && d.end.owner != pid || d.epollOwner != 0 && d.epollOwner != pid || d.kind == epoll) {
			return nil, w.Denied
		}
		s.description = d
	}
	return v, nil
}

func (v levelVector) resolve(fd int32) (w.Source, error) {
	s := v[uint32(fd)]
	if s == nil {
		return w.Source{}, w.Denied
	}
	if s.logical != 0 {
		id := uint64(s.logical)
		return w.Source{Opened: ref(12, id), SlotGen: id, Inspect: func() (uint32, uint64) { return s.value, s.generation }}, nil
	}
	if s.description == nil {
		return w.Source{}, w.Stale
	}
	id := space + s.description.object
	return w.Source{Opened: ref(9, id), SlotGen: id, Inspect: func() (uint32, uint64) { return s.value, s.generation }}, nil
}

func (a *authority) levelStep(ctx context.Context, p *waitPort, q operation, now uint64) error {
	a.mu.Lock()
	defer a.mu.Unlock()
	if !a.cfg.Admit() || a.uncertain.Load() {
		return w.Denied
	}
	if q.h == portBase+q.tid && len(p.levels.low()) != 0 {
		if e := p.levels.refresh(q.in, false); e != nil {
			return e
		}
	}
	for _, s := range p.levels {
		d := s.description
		if d == nil {
			continue
		}
		value := uint32(w.InvalidFD)
		if !d.closed {
			var err error
			if d.kind == file {
				value = s.ask & 5
			} else {
				value, err = a.ready(ctx, d, s.ask)
			}
			if err != nil {
				return control.ErrAgain
			}
		}
		if s.generation == 0 || value != s.value {
			s.generation++
			s.value = value
		}
	}
	err := p.ticket.ReadyStep(p.levels.resolve, nil, now, false)
	if err == nil && a.cfg.Log != nil && len(p.levels.low()) != 0 {
		a.cfg.Log("GLENDA:WEB mixed-ready tid=%d serial=%d sender=%d method=%d", q.tid, p.op.Serial, q.sender, p.command.Method)
	}
	return err
}
