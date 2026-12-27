package nginx

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	w "glenda/services/management/wait"
	"glenda/services/network/portal"
	"sync"
	"time"
)

const (
	wordHandle    = 46
	readyHandle   = 47
	factoryHandle = 48
	pipeHandle    = 49
	portBase      = 0x20000
	workerEpoch   = uint64(2<<56 | 1)
	heapBase      = 0x4000000
)

func numbered(h uint64, method uint32) bool {
	return h == wordHandle || h == readyHandle || h == pipeHandle || (h == factoryHandle || h > portBase) && method == 1
}
func areaOffset(tid uint64) uint64 { return (16 << 20) - (68-tid)*4096 }
func (s *Service) waitAdapter(ctx context.Context, r Request, mem Memory) (Reply, error) {
	denied := Reply{Business: 2}
	if r.PID != s.cfg.Worker || r.TID < 1 || r.TID > 64 {
		return denied, nil
	}
	p := r.Payload
	q := operation{identity: identity{r.PID, r.TID, r.Handle}, method: r.Method, sender: s.cfg.Local}
	v := &q.arg
	n := len(p)
	var local localVector
	switch r.Handle {
	case factoryHandle:
		if r.Method != 1 || n != 28 || le.Uint32(p[24:]) != 1 {
			return Reply{Business: 1}, nil
		}
		v[0], v[1], v[2] = le.Uint64(p[8:]), le.Uint64(p[16:]), 1
	case wordHandle, readyHandle, pipeHandle:
		if n != 64 && n != 60 && n != 56 || le.Uint64(p[24:]) != portBase+r.TID || le.Uint64(p[32:]) != 7 || le.Uint64(p[40:]) != areaOffset(r.TID) {
			return denied, nil
		}
		size := le.Uint32(p[48:])
		if size < 96 || size > 4096 {
			return denied, nil
		}
		area, e := get(mem, heapBase+areaOffset(r.TID), size)
		if e != nil {
			return denied, nil
		}
		protocol := w.Word
		if r.Handle == pipeHandle {
			if r.Method != 1 {
				return denied, nil
			}
			protocol = w.Pipe
		} else if r.Handle == readyHandle {
			protocol = w.Ready
			if r.Method < 1 || r.Method > 3 {
				return denied, nil
			}
		}
		c, e := w.Decode(protocol, uint16(r.Method), p, area)
		if e != nil || c.TimeMode > 1 || c.Operation.Epoch != workerEpoch || c.Operation.Serial >= space {
			return Reply{Business: 1}, nil
		}
		v[0], v[1] = c.Operation.Epoch, c.Operation.Serial
		v[2], v[3], v[4] = uint64(c.Options)|uint64(c.TimeMode)<<32, c.Time, uint64(c.Argument)
		if protocol == w.Word {
			v[5], e = mem.Key(c.Address)
			if e == nil && c.Method == 3 {
				v[6], e = mem.Key(c.Address2)
				q.in = le.AppendUint32(le.AppendUint32(nil, c.Move), c.Expected)
			}
			if e != nil {
				return denied, nil
			}
		} else {
			v[5] = uint64(uint32(c.FD))
			q.in = c.Input
			if protocol == w.Pipe {
				if c.Options != 0 || c.Output != uint32(c.Count) || c.Count > 4000 {
					return Reply{Business: 1}, nil
				}
				v[4] = c.Count
			} else if c.Method != 3 {
				vector, err := interests(c)
				if err != nil {
					return denied, nil
				}
				local = localVector{op: c.Operation, asks: vector.low()}
				observed, err := observeLocal(mem, local.asks)
				if err != nil {
					return denied, nil
				}
				q.in = append(q.in, observed...)
				v[6] = uint64(len(observed))
			}
		}
	case portBase + r.TID:
		switch {
		case r.Method == 1 && n == 48 && le.Uint64(p[24:]) == 0 && le.Uint64(p[40:]) == 48:
			v[0], v[1] = le.Uint64(p[8:]), le.Uint64(p[16:])
			q.limit = 64
			v[6] = le.Uint64(p[32:])
			if v[6] != 0 {
				ready, err := s.awaitTake(ctx, q, mem)
				if err != nil || ready.code != 0 {
					return Reply{Business: ready.code}, err
				}
				if ready.value == retryClaim {
					q.method, v[3] = 7, 2
				}
			}
		case r.Method == 3 && n == 16:
			v[0] = le.Uint64(p[8:])
		case r.Method == 6 && n == 24:
			v[0], v[1] = le.Uint64(p[8:]), le.Uint64(p[16:])
		case r.Method == 7 && n == 24:
			v[0], v[1] = le.Uint64(p[8:]), le.Uint64(p[16:])
			var err error
			q.in, err = s.observeWait(r.TID, w.Op{Epoch: v[0], Serial: v[1]}, mem)
			if err != nil {
				return denied, nil
			}
		default:
			return denied, nil
		}
	default:
		return denied, nil
	}
	var a answer
	var e error
	if s.cfg.Local == 2 {
		a = s.authority.execute(ctx, q)
	} else {
		if shared := s.authority.shared; shared != nil && q.h == wordHandle {
			if _, err := shared.submit(q); err != nil {
				return denied, nil
			}
		}
		a, e = s.call(ctx, q)
	}
	if e != nil {
		return Reply{}, e
	}
	if (r.Handle == wordHandle || r.Handle == readyHandle || r.Handle == pipeHandle) && a.code == 0 && s.cfg.Local == 1 {
		s.localMu.Lock()
		s.vectors[r.TID] = local
		s.localMu.Unlock()
	}
	if len(a.out) != 0 && (q.limit != 64 || len(a.out) != 64) {
		return Reply{}, portal.ErrProtocol
	}
	if r.Method == 7 && a.value == 2 {
		if e = delay(ctx, time.Millisecond); e != nil {
			return Reply{}, e
		}
	}
	return Reply{Business: a.code, Value: a.value, Payload: a.out}, nil
}

type waitRegistry struct {
	mu    sync.Mutex
	ports map[uint64]*waitPort
	words *m.WordQueues
	pairs map[w.Ref]*pairDriver
	began time.Time
}
type waitPort struct {
	shared               *sharedPair
	reserved             w.Op
	receipts             map[w.Op]takeReceipt
	input                *descriptor
	levels               levelVector
	port                 *w.Port
	session              w.Session
	route                w.Route
	ticket               *w.Ticket
	allocation, op, take w.Op
	claim                uint64
	acknowledged         map[w.Op]uint64
	ackedClaims          map[uint64]w.Op
	command              w.Command
}
type pairDriver struct {
	machine *m.Machine
	owner   m.Peer
}

func (d *pairDriver) Invoke(q m.Request, b []byte) error {
	_, e := d.machine.Apply(d.owner, q, b)
	return e
}
func (d *pairDriver) Seal(op w.Op, b []byte) (m.Block, error) {
	return m.Block{Token: m.Token{Slot: op.Serial, Generation: op.Epoch}, Bytes: uint64(len(b)), Digest: sha256.Sum256(b)}, nil
}
func ref(group, id uint64) w.Ref {
	return w.Ref{ID: control.ID{Issuer: workerEpoch, Serial: space + group}, Sub: id}
}
func (a *authority) waitCall(ctx context.Context, q operation) answer {
	reg := &a.waits
	reg.mu.Lock()
	defer reg.mu.Unlock()
	if !a.cfg.Admit() || q.pid != a.cfg.Worker || q.tid > 64 || a.cfg.WaitResult == nil || a.cfg.LoadWord == nil || a.cfg.Peer == nil {
		return fail(2)
	}
	if reg.ports == nil {
		reg.ports = map[uint64]*waitPort{}
		reg.words = m.NewWordQueues(65536)
		reg.pairs = map[w.Ref]*pairDriver{}
		reg.began = time.Now()
	}
	from := w.Peer{Node: q.sender, Boot: a.cfg.Peer(q.sender)}
	if !from.Valid() {
		return fail(2)
	}
	p := reg.ports[q.tid]
	if q.h == factoryHandle && q.method == 1 {
		op := w.Op{Epoch: q.arg[0], Serial: q.arg[1]}
		if op.Epoch != workerEpoch || op.Serial == 0 || op.Serial >= space || q.arg[2] != 1 {
			return fail(1)
		}
		if p != nil {
			if p.route.At == from && p.allocation == op {
				return ok(portBase + q.tid)
			}
			return fail(10)
		}
		for _, other := range reg.ports {
			if other.allocation == op {
				return fail(10)
			}
		}
		p = &waitPort{allocation: op, acknowledged: make(map[w.Op]uint64), ackedClaims: make(map[uint64]w.Op), session: w.Session{Ref: ref(1, q.tid), Generation: 1}, route: w.Route{At: from, Thread: ref(2, q.tid), Run: q.sender, Generation: 1}}
		var e error
		p.port, e = w.NewPort(ref(3, q.tid), p.session, 1)
		if e != nil {
			return fail(5)
		}
		reg.ports[q.tid] = p
		return ok(portBase + q.tid)
	}
	if p == nil || p.route.At != from {
		return fail(2)
	}
	now := uint64(time.Since(reg.began))
	op := w.Op{Epoch: q.arg[0], Serial: q.arg[1]}
	if q.h == wordHandle || q.h == readyHandle || q.h == pipeHandle {
		if p.ticket != nil && p.op != op {
			return fail(7)
		}
		return a.submitWait(ctx, p, q, op, now)
	}
	if q.h != portBase+q.tid {
		return fail(3)
	}
	if q.method == 7 && q.arg[6] != 0 {
		if q.arg[3] != 2 {
			return a.probeTake(ctx, p, q, op, now)
		}
		if q.sender != 1 || p.take != op || p.claim == 0 || q.limit != 64 || len(q.in) != 0 {
			return fail(3)
		}
		a.cfg.Log("GLENDA:WEB take reissue peer=1 tid=%d serial=%d take=%d batch=%d", q.tid, p.op.Serial, op.Serial, p.claim)
		q.method = 1
	}
	if q.method == 7 && p.acknowledged[op] != 0 {
		return ok(4)
	}
	if q.method == 3 && p.ackedClaims[q.arg[0]].Valid() {
		return ok(0)
	}
	if p.ticket == nil {
		return fail(3)
	}
	switch q.method {
	case 6:
		if op != p.op {
			return fail(3)
		}
		if ev, done := p.ticket.Query(); done {
			if ev.Outcome == -13 {
				return ok(0)
			}
			return fail(11)
		}
		var e error
		switch {
		case p.command.Protocol == w.Pipe:
			e = p.ticket.IOStep(p.input.end.queue, now, true)
		case p.command.Protocol == w.Ready:
			e = p.ticket.ReadyStep(nil, nil, now, true)
		case p.shared != nil && p.command.Method == 1:
			e = p.shared.step(ctx, p, now, m.Cancelled)
		case p.command.Protocol == w.Word && p.command.Method == 1:
			e = p.ticket.WordStep(reg.words, ref(7, p.op.Serial), 1, wordMapping(a), now, m.Cancelled)
		default:
			return fail(4)
		}
		if e != nil && e != control.ErrAgain {
			return fail(8)
		}
		if ev, done := p.ticket.Query(); done && ev.Outcome != -13 {
			return fail(11)
		}
		return ok(0)
	case 7:
		if op != p.op {
			return fail(3)
		}
		if e := a.progress(ctx, p, q, now); e != nil && e != control.ErrAgain {
			return fail(8)
		}
		if _, done := p.ticket.Query(); done {
			return ok(3)
		}
		a.observeQuery(q)
		return ok(2)
	case 1:
		if op.Epoch != workerEpoch || q.limit != 64 {
			return fail(1)
		}
		if p.reserved.Valid() && p.reserved != op {
			return fail(10)
		}
		if receipt, ok := p.receipts[op]; ok {
			if receipt.until != q.arg[6] || receipt.code == takePolling {
				return fail(10)
			}
			if receipt.code == 0 && receipt.business != p.op {
				return fail(3)
			}
			if receipt.code != 0 {
				return fail(receipt.code)
			}
		} else if q.arg[6] != 0 {
			return fail(10)
		}
		id, items, e := p.port.Take(p.session, op, 1)
		if e != nil || len(items) != 1 {
			return fail(7)
		}
		if _, e = p.port.Save(p.session, id, 0); e != nil {
			return fail(3)
		}
		var out []byte
		e = p.ticket.Dispatch(p.route, func(ev m.Event) error {
			out = le.AppendUint64(le.AppendUint64(nil, id), 1)
			var e error
			out, e = binary.Append(out, le, ev)
			return e
		})
		if e != nil {
			return fail(3)
		}
		if out == nil {
			out = le.AppendUint64(le.AppendUint64(nil, id), 1)
			out, _ = binary.Append(out, le, items[0])
		}
		if p.claim != 0 && p.route.Generation > 1 {
			a.cfg.Log("GLENDA:WEB claim replay tid=%d serial=%d batch=%d take=%d", q.tid, p.op.Serial, id, op.Serial)
		}
		if q.arg[6] != 0 {
			a.cfg.Log("GLENDA:WEB take ready tid=%d serial=%d take=%d batch=%d", q.tid, p.op.Serial, op.Serial, id)
		}
		p.reserved = w.Op{}
		p.take, p.claim = op, id
		return answer{out: out}
	case 3:
		if q.arg[0] != p.claim || p.port.Ack(p.session, p.take, p.claim) != nil {
			return fail(3)
		}
		p.acknowledged[p.op], p.ackedClaims[p.claim] = p.claim, p.take
		p.ticket, p.take, p.claim = nil, w.Op{}, 0
		p.levels, p.input = nil, nil
		return ok(0)
	}
	return fail(1)
}

// Reconstruct the local service grant from validated identities. The wire
// operation carries object-relative word offsets, never application VAs.
func (a *authority) submitWait(ctx context.Context, p *waitPort, q operation, op w.Op, now uint64) answer {
	v := q.arg
	if op.Epoch != workerEpoch || !op.Valid() || op.Serial >= space || v[2]>>32 > 1 {
		return fail(1)
	}
	request := make([]byte, 64)
	for i, val := range []uint64{q.h, op.Epoch, op.Serial, portBase + q.tid, 7, areaOffset(q.tid)} {
		le.PutUint64(request[8*i:], val)
	}
	area := make([]byte, 96)
	le.PutUint64(area, v[2])
	le.PutUint64(area[8:], v[3])
	protocol := w.Word
	var low []byte
	if q.h == wordHandle {
		// Only a local platform ticket can refer to a private B page.
		limit := uint64(256 << 20)
		if q.sender == 2 && a.cfg.Local == 2 {
			limit *= 2
		}
		if v[5] >= limit || q.method == 3 && (v[6] >= limit || len(q.in) != 8) {
			return fail(1)
		}
		le.PutUint64(request[52:], v[5])
		le.PutUint32(request[60:], uint32(v[4]))
		if q.method == 3 {
			area = append(le.AppendUint64(area, v[6]), q.in...)
			le.PutUint32(area[24:], 16)
		}
	} else if q.h == pipeHandle {
		if q.method != 1 || v[4] > 4000 || v[5] >= FirstFD+64 || v[5] < FirstFD || v[6] != 0 || uint64(len(q.in))+v[4] > 4000 || v[2] != 1<<32 || v[3] != 0 {
			return fail(1)
		}
		protocol = w.Pipe
		le.PutUint32(request[52:], uint32(v[5]))
		le.PutUint64(request[56:], v[4])
		le.PutUint32(area[24:], uint32(len(q.in)))
		le.PutUint32(area[28:], uint32(v[4]))
		area = append(area, q.in...)
		area = append(area, make([]byte, v[4])...)
	} else if q.method == 1 || q.method == 2 {
		if v[4] == 0 || v[4] > 1024 || v[5] != 0 || v[6] > FirstFD*16 || v[6]%16 != 0 {
			return fail(1)
		}
		input, output := v[4]*8, v[4]*2
		if q.method == 2 {
			output = 3 * ((v[4] + 7) / 8)
			input = 8 + output
		}
		if input+v[6] != uint64(len(q.in)) || input+output > 4000 {
			return fail(1)
		}
		protocol = w.Ready
		request = request[:56]
		le.PutUint32(request[52:], uint32(v[4]))
		le.PutUint32(area[24:], uint32(input))
		le.PutUint32(area[28:], uint32(output))
		area = append(area, q.in[:input]...)
		low = q.in[input:]
		area = append(area, make([]byte, output)...)
	} else {
		if v[4] > 333 || v[4] == 0 || v[5] < FirstFD || v[5] >= FirstFD+64 || q.method != 3 {
			return fail(1)
		}
		protocol = w.Ready
		request = request[:60]
		le.PutUint32(request[52:], uint32(v[5]))
		le.PutUint32(request[56:], uint32(v[4]))
		le.PutUint32(area[28:], uint32(v[4]*12))
		area = append(area, make([]byte, 12*v[4])...)
	}
	le.PutUint32(request[48:], uint32(len(area)))
	var pair *sharedPair
	if a.shared != nil && protocol == w.Word {
		var err error
		pair, err = a.shared.submit(q)
		if err != nil {
			return fail(2)
		}
	}
	var cmd w.Command
	var levels levelVector
	var input *descriptor
	g := w.Grant{Route: p.route, Area: w.Region{Object: ref(4, 0), Generation: 1, Offset: areaOffset(q.tid), Bytes: area},
		Check: func(c w.Command) error {
			if c.Target != q.h || c.Port != portBase+q.tid || c.Memory != 7 || c.Operation != op || c.Offset != areaOffset(q.tid) {
				return w.Denied
			}
			if protocol == w.Pipe {
				// A repeat still has to match the Port's original fingerprint
				// and route. Never resolve its fd again or authorize fallback
				// merely because a new object now occupies that number.
				if (p.ticket != nil && p.op == op) || p.acknowledged[op] != 0 {
					return nil
				}
				a.mu.Lock()
				defer a.mu.Unlock()
				input = a.fds[uint32(c.FD)]
				if input == nil || input.closed || input.end != nil && input.end.owner != q.pid || input.epollOwner != 0 && input.epollOwner != q.pid {
					return w.Denied
				}
				if input.kind != pipe {
					return w.Unsupported
				}
				if input.end.writer || input.flags&nonblock == 0 {
					return w.Denied
				}
				if err := input.end.queue.ValidateIO(c); err != nil {
					return err
				}
			}
			if protocol == w.Ready && q.method != 3 {
				var err error
				levels, err = a.captureLevels(c, q.pid, low)
				if err != nil {
					return err
				}
			}
			cmd = c
			return nil
		},
		Drain: func() error {
			if !a.cfg.Admit() || p.route.At.Boot != a.cfg.Peer(p.route.At.Node) {
				return w.Denied
			}
			used := le.Uint32(area[88:])
			start := 96 + int(le.Uint32(area[24:]))
			if used > uint32(len(area)-start) {
				return w.Invalid
			}
			if used != 0 {
				if e := a.cfg.WaitResult(q.tid, uint64(start), area[start:start+int(used)]); e != nil {
					return e
				}
			}
			err := a.cfg.WaitResult(q.tid, 64, area[64:96])
			if pair != nil && err == nil {
				if q.method == 3 {
					pair.moved = le.Uint64(area[64:]) == 1 && le.Uint32(area[72:]) == 0
				}
				a.cfg.Log("GLENDA:WEB shared result tid=%d serial=%d method=%d address=%d value=%d", q.tid, op.Serial, q.method, v[5], le.Uint64(area[64:]))
			}
			return err
		}}
	t, fresh, e := p.port.Submit(protocol, uint16(q.method), request, g, now)
	if e != nil {
		if v, ok := e.(w.WaitError); ok {
			return fail(uint64(v))
		}
		return fail(1)
	}
	if fresh {
		p.ticket, p.op, p.command = t, op, cmd
		p.shared = pair
		p.levels, p.input = levels, input
		if levels != nil {
			for _, key := range levels.low() {
				fd := uint32(key)
				a.cfg.Log("GLENDA:WEB mixed peer=%d tid=%d serial=%d method=%d fd=%d logical=%d", q.sender, q.tid, op.Serial, q.method, fd, levels[fd].logical)
			}
		}
		a.cfg.Log("GLENDA:NGINX registered peer=%d tid=%d epoch=%d serial=%d target=%d method=%d", q.sender, q.tid, op.Epoch, op.Serial, q.h, q.method)
		if protocol == w.Word || protocol == w.Pipe || levels != nil {
			if e = a.progress(ctx, p, q, now); e != nil && e != control.ErrAgain {
				a.cfg.Log("GLENDA:NGINX pending tid=%d op=%v error=%v", q.tid, op, e)
			}
		}
	}
	return ok(0)
}
func (a *authority) progress(ctx context.Context, p *waitPort, q operation, now uint64) error {
	if _, done := p.ticket.Query(); done {
		return nil
	}
	if p.shared != nil {
		return p.shared.step(ctx, p, now, m.Pending)
	}
	c := p.command
	if c.Protocol == w.Pipe {
		a.mu.Lock()
		defer a.mu.Unlock()
		if !a.cfg.Admit() || a.uncertain.Load() || p.input == nil || p.input.end.owner != q.pid {
			return w.Denied
		}
		err := p.ticket.IOStep(p.input.end.queue, now, false)
		if err == nil {
			p.input.end.peer.edge++
			a.cfg.Log("GLENDA:WEB pipe read tid=%d serial=%d object=%d vectors=%v count=%d", q.tid, p.op.Serial, p.input.object, c.Vectors, c.Count)
		}
		return err
	}
	if c.Protocol == w.Ready {
		if c.Method != 3 {
			return a.levelStep(ctx, p, q, now)
		}
		return a.readyStep(ctx, p, q, now)
	}
	x := wordMapping(a)
	reg := &a.waits
	if c.Method != 3 {
		return p.ticket.WordStep(reg.words, ref(7, p.op.Serial), 1, x, now, m.Pending)
	}
	root := x.Mapping
	if c.Options&w.Private == 0 {
		root = x.Backing
	}
	d := reg.pairs[root]
	if d == nil {
		self := m.Peer{Node: 2, Boot: a.cfg.Peer(2)}
		allow := func(caller m.Peer, r m.Request) bool { return caller == self && r.Object == root && a.cfg.Admit() }
		machine, e := m.NewMachine(m.Options{Family: m.WaitFamily, Root: root, Self: self, Owner: self, Coordinator: self, Participants: []m.Peer{self}, Generation: 1, Hooks: m.Hooks{Authorize: allow, Admit: allow, Proof: allow, HoldPair: func(op m.Op, v m.PreparePair) error { return reg.words.HoldPair(op, v, 1) }, ApplyPair: reg.words.ApplyPair}})
		if e != nil {
			return e
		}
		d = &pairDriver{machine, self}
		reg.pairs[root] = d
	}
	return p.ticket.Requeue(reg.words, m.Op{Epoch: d.owner.Boot, Serial: space*2 + p.op.Serial}, x, x, d)
}

type watchTracker struct {
	ep     *w.Epoll
	active map[watchKey]*tracked
}
type tracked struct {
	w               *watch
	key             w.Watch
	slot, seq, edge uint64
	last            uint32
}

func (a *authority) readyStep(ctx context.Context, p *waitPort, q operation, now uint64) error {
	a.mu.Lock()
	defer a.mu.Unlock()
	d := a.fds[uint32(p.command.FD)]
	if d == nil || d.kind != epoll || d.epollOwner != 0 && d.epollOwner != q.pid || len(q.in)%8 != 0 {
		return w.Stale
	}
	id := ref(8, d.object)
	if d.tracker == nil {
		d.tracker = &watchTracker{w.NewEpoll(id), make(map[watchKey]*tracked)}
	}
	t := d.tracker
	for fd, x := range t.active {
		if d.watches[fd] != x.w {
			if e := t.ep.Remove(x.key, x.slot); e != nil {
				return e
			}
			delete(t.active, fd)
		}
	}
	for _, observed := range a.pollSet(ctx, d, q.in, false) {
		fd, item, ready := observed.fd, observed.w, observed.mask
		slot := uint64(fd) + 1
		var edge uint64
		if fd >= FirstFD {
			target := observed.d
			if target == nil {
				return w.Stale
			}
			slot = space + target.object
			edge = target.pulse(item.mask)
			if observed.err != nil {
				return observed.err
			}
		}
		key := watchKey{fd, observed.d}
		ready &= item.mask | 24
		x := t.active[key]
		if x == nil {
			x = &tracked{w: item, key: w.Watch{FD: int32(fd), Opened: ref(9, slot)}, slot: slot, seq: 1, last: ready, edge: edge}
			if e := t.ep.Arm(x.key, slot, item.mask, item.cookie, item.mask>>31 != 0, item.mask&(1<<30) != 0, x.seq, ready); e != nil {
				return e
			}
			t.active[key] = x
		} else {
			if x.slot != slot {
				return w.Stale
			}
			if x.edge != edge || x.last != ready {
				x.seq++
				x.last = ready
				x.edge = edge
			}
			if e := t.ep.Notify(x.key, slot, x.seq, ready); e != nil {
				return e
			}
		}
	}
	return p.ticket.ReadyStep(func(fd int32) (w.Source, error) { return w.Source{Opened: id, SlotGen: d.object}, nil }, t.ep, now, false)
}

func wordMapping(a *authority) w.Mapping {
	return w.Mapping{Mapping: ref(5, 0), Backing: ref(6, 0), Length: 512 << 20, Version: 1, OwnerGeneration: 1, Coherent: true, Authorized: true, Load32: func(off, version uint64) (uint32, error) {
		if version != 1 {
			return 0, w.Stale
		}
		return a.cfg.LoadWord(off)
	}}
}

func (s *Service) observeWait(tid uint64, op w.Op, mem Memory) ([]byte, error) {
	var data []byte
	if asks := s.lowVector(tid, op); len(asks) != 0 {
		return observeLocal(mem, asks)
	}
	s.localMu.Lock()
	for fd, mask := range s.local {
		ready, e := mem.PollLocal(fd, mask)
		if e != nil {
			s.localMu.Unlock()
			return nil, e
		}
		if ready == 0 {
			continue
		}
		data = le.AppendUint32(data, uint32(fd))
		data = le.AppendUint32(data, ready)
	}
	s.localMu.Unlock()
	return data, nil
}
