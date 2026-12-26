package wait

import (
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"slices"
	"sync"
)

const (
	In        uint32 = 1
	Priority  uint32 = 2
	Out       uint32 = 4
	Error     uint32 = 8
	Hangup    uint32 = 16
	InvalidFD uint32 = 32
)

// Source binds an FD slot to its original open object. Inspect follows
// that object, never a fresh lookup by FD after close and reuse.
type Source struct {
	Opened  Ref
	SlotGen uint64
	Inspect func() (uint32, uint64)
}
type Resolve func(fd int32) (Source, error)
type interest struct {
	m.Interest
	source Source
}
type readyWork struct {
	items []interest
	ep    *Epoll
}

func (w *readyWork) add(fd int32, ordinal, events uint32, resolve Resolve, poll bool) error {
	if fd < 0 {
		return nil
	}
	s, err := resolve(fd)
	if err != nil {
		if !poll || err != Stale {
			return err
		}
	} else if !s.Opened.ID.Valid() || s.Inspect == nil || s.SlotGen == 0 {
		return Denied
	}
	w.items = append(w.items, interest{m.Interest{FD: fd, Ordinal: ordinal, Events: events, SlotGen: s.SlotGen, Opened: s.Opened}, s})
	return nil
}
func (t *Ticket) ReadyStep(resolve Resolve, ep *Epoll, now uint64, cancel bool) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.done {
		return nil
	}
	c := t.c
	if c.Protocol != Ready {
		return Invalid
	}
	if cancel {
		t.settle(Result{}, -13)
		return nil
	}
	w, ok := t.work.(*readyWork)
	if !ok {
		w = &readyWork{}
		if resolve == nil {
			return Invalid
		}
		switch c.Method {
		case 1:
			for i := uint32(0); i < c.Argument; i++ {
				b := c.Input[i*8:]
				e := w.add(int32(le.Uint32(b)), i, uint32(le.Uint16(b[4:])), resolve, true)
				if e != nil {
					return e
				}
			}
		case 2:
			width := (uint64(c.Argument) + 7) / 8
			masks := [3]uint32{In | Hangup | Error | 0x40 | 0x80, Out | Error | 0x100 | 0x200, Priority}
			for k := range 3 {
				set := c.Input[8+uint64(k)*width : 8+uint64(k+1)*width]
				for i, b := range set {
					for j := 0; b != 0; j, b = j+1, b>>1 {
						if b&1 == 0 {
							continue
						}
						fd := int32(8*i + j)
						if e := w.add(fd, uint32(k), masks[k], resolve, false); e != nil {
							if e == Stale {
								t.settle(failure(9), 0)
								return nil
							}
							return e
						}
					}
				}
			}
		case 3:
			s, e := resolve(c.FD)
			if e != nil || ep == nil || s.Opened != ep.id || s.SlotGen == 0 {
				return Denied
			}
			w.ep = ep
		}
		t.work = w
	}
	timeout := t.expired(now)
	if w.ep != nil {
		rows, e := w.ep.take(c.Operation, c.Argument, timeout)
		if e != nil {
			return e
		}
		b := make([]byte, 0, len(rows)*12)
		for _, r := range rows {
			b = le.AppendUint64(le.AppendUint32(b, r.Ready), r.UserData)
		}
		t.settle(Result{Value: int64(len(rows)), Output: b}, 0)
		return nil
	}
	out := make([]byte, c.Output)
	n := int64(0)
	for i := range w.items {
		x := &w.items[i]
		if x.source.Inspect == nil {
			x.Ready = InvalidFD
		} else {
			events, gen := x.source.Inspect()
			if c.Method == 2 && events&InvalidFD != 0 {
				t.settle(failure(9), 0)
				return nil
			}
			if gen == 0 || gen < x.SourceGen {
				return Stale
			}
			x.SourceGen = gen
			x.Ready = events & x.Events
			if c.Method == 1 {
				x.Ready |= events & (Error | Hangup | InvalidFD)
			}
		}
		if x.Ready == 0 {
			continue
		}
		n++
		if c.Method == 1 {
			le.PutUint16(out[2*x.Ordinal:], uint16(x.Ready))
		} else {
			out[x.Ordinal*(c.Output/3)+uint32(x.FD)/8] |= 1 << (uint32(x.FD) % 8)
		}
	}
	if n == 0 && !timeout {
		return control.ErrAgain
	}
	t.settle(Result{Value: n, Output: out}, 0)
	return nil
}

type Watch struct {
	Opened Ref
	FD     int32
}
type Epoll struct {
	mu      sync.Mutex
	id      Ref
	watches map[Watch]*m.Interest
	queue   []Watch
	batches map[Op][]m.Interest
	order   uint64
}

func NewEpoll(id Ref) *Epoll {
	return &Epoll{id: id, watches: make(map[Watch]*m.Interest), batches: make(map[Op][]m.Interest)}
}

const (
	edge      uint32 = 1
	once      uint32 = 2
	disabled  uint32 = 4
	queued    uint32 = 8
	extracted uint32 = 16
)

func (e *Epoll) Arm(w Watch, slotGen uint64, events uint32, user uint64, edgeTriggered, oneShot bool, sourceGen uint64, ready uint32) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if !e.id.ID.Valid() || w.FD < 0 || !w.Opened.ID.Valid() || slotGen == 0 || sourceGen == 0 {
		return Invalid
	}
	if old := e.watches[w]; old != nil {
		if old.SlotGen != slotGen || old.SourceGen > sourceGen {
			return Stale
		}
		e.remove(w)
	}
	r := &m.Interest{FD: w.FD, SlotGen: slotGen, Opened: w.Opened, Events: events, UserData: user, SourceGen: sourceGen}
	if edgeTriggered {
		r.Flags |= edge
	}
	if oneShot {
		r.Flags |= once
	}
	e.watches[w] = r
	return e.enqueue(w, r, ready)
}
func (e *Epoll) remove(w Watch) {
	delete(e.watches, w)
	if i := slices.Index(e.queue, w); i >= 0 {
		e.queue = slices.Delete(e.queue, i, i+1)
	}
}
func (e *Epoll) Remove(w Watch, slot uint64) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if v := e.watches[w]; v == nil || v.SlotGen != slot {
		return Stale
	}
	e.remove(w)
	return nil
}
func (e *Epoll) enqueue(w Watch, r *m.Interest, ready uint32) error {
	if r.Flags&disabled != 0 {
		return nil
	}
	ready &= r.Events | Error | Hangup
	if r.Flags&edge != 0 {
		ready |= r.Ready
	}
	r.Ready = ready
	if ready == 0 {
		if r.Flags&queued != 0 {
			e.queue = slices.DeleteFunc(e.queue, func(x Watch) bool { return x == w })
			r.Flags &^= queued
			r.Order = 0
		}
		return nil
	}
	if r.Flags&queued == 0 {
		if e.order == ^uint64(0) {
			return Exhausted
		}
		e.order++
		r.Order = e.order
		r.Flags |= queued
		e.queue = append(e.queue, w)
	}
	return nil
}

// Notify uses the source's edge sequence. Rechecking a level with the
// same sequence cannot fabricate a new edge.
func (e *Epoll) Notify(w Watch, slot, gen uint64, ready uint32) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	r := e.watches[w]
	if r == nil || r.SlotGen != slot || gen < r.SourceGen {
		return Stale
	}
	if gen == r.SourceGen && r.Flags&edge != 0 {
		return nil
	}
	r.SourceGen = gen
	return e.enqueue(w, r, ready)
}
func (e *Epoll) take(op Op, maxEvents uint32, timeout bool) ([]m.Interest, error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if b, ok := e.batches[op]; ok {
		return slices.Clone(b), nil
	}
	n := min(len(e.queue), int(maxEvents))
	if n == 0 && !timeout {
		return nil, control.ErrAgain
	}
	if uint64(n) > ^uint64(0)-e.order {
		return nil, Exhausted
	}
	batch := make([]m.Interest, n)
	for i := range batch {
		w := e.queue[0]
		e.queue = e.queue[1:]
		r := e.watches[w]
		r.Order = 0
		r.Flags &^= queued
		if r.Flags&once != 0 {
			r.Flags |= disabled
		}
		batch[i] = *r
		batch[i].Flags |= extracted
		batch[i].Ordinal = uint32(i)
		batch[i].Operation = op
		if r.Flags&(edge|disabled) != 0 {
			r.Ready = 0
		} else {
			_ = e.enqueue(w, r, r.Ready)
		}
	}
	e.batches[op] = batch
	return slices.Clone(batch), nil
}
func (e *Epoll) Snapshot() []m.Interest {
	e.mu.Lock()
	defer e.mu.Unlock()
	var result []m.Interest
	for _, v := range e.watches {
		result = append(result, *v)
	}
	for _, b := range e.batches {
		result = append(result, b...)
	}
	return result
}
func RestoreEpoll(id Ref, rows []m.Interest) (*Epoll, error) {
	if !id.ID.Valid() {
		return nil, Invalid
	}
	e := NewEpoll(id)
	orders := make(map[uint64]bool)
	for _, r := range rows {
		if r.FD < 0 || !r.Opened.ID.Valid() || r.SlotGen == 0 || r.SourceGen == 0 || r.Flags > 31 || r.Reserved != 0 || (r.Order != 0) != (r.Flags&queued != 0) {
			return nil, Invalid
		}
		if r.Flags&extracted != 0 {
			if !r.Operation.Valid() || r.Order != 0 || r.Ready == 0 || r.Ordinal != uint32(len(e.batches[r.Operation])) {
				return nil, Invalid
			}
			e.batches[r.Operation] = append(e.batches[r.Operation], r)
			continue
		}
		w := Watch{r.Opened, r.FD}
		if e.watches[w] != nil || r.Operation != (Op{}) || r.Order != 0 && (orders[r.Order] || r.Ready == 0 || r.Flags&disabled != 0) {
			return nil, Conflict
		}
		e.watches[w] = &r
		if r.Order != 0 {
			orders[r.Order] = true
			e.queue = append(e.queue, w)
			e.order = max(e.order, r.Order)
		}
	}
	slices.SortFunc(e.queue, func(a, b Watch) int {
		if e.watches[a].Order < e.watches[b].Order {
			return -1
		}
		if a == b {
			return 0
		}
		return 1
	})
	return e, nil
}
