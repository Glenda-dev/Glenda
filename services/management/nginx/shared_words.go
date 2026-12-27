package nginx

import (
	"context"
	"encoding/binary"
	"sync"
	"sync/atomic"

	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	w "glenda/services/management/wait"
	"glenda/services/network/portal"
)

// EnableSharedWords opts the libc movement fixture into one split queue pair.
// The two application services derive the same grant from a checked image
// and the original Submit. No command received on the pair link creates it.
func (x *Movement) EnableSharedWords() error {
	c := x.s.cfg
	if x.mode != 12 || !c.ReplayMaps || c.Master != 2 || c.Worker != 3 || c.Peer == nil ||
		c.LoadWord == nil || x.started.Load() || x.s.authority.shared != nil {
		return portal.ErrDenied
	}
	x.s.authority.shared = &sharedWords{movement: x}
	return nil
}

type sharedWords struct {
	movement *Movement
	pages    atomic.Pointer[sharedPages]
	mu       sync.Mutex
	pair     *sharedPair
}

type sharedPages struct {
	x, y w.Mapping
}

type sharedPair struct {
	*sharedPages
	wait, control, requeue m.Op
	queues                 *m.WordQueues
	session                *m.PairSession
	delivery               *m.PairDelivery
	moved                  bool // original event owner, serialized by waitRegistry.mu
}

// The platform validated the full GWM1 plan on both nodes. Require exactly
// two writable, separately backed worker pages and the matching parent aliases.
// Key() and LoadWord() exchange offsets in this plan, never user pointers.
func sharedLayout(plan []byte, manager uint64, load func(uint64) (uint32, error)) (*sharedPages, error) {
	const header = 32 + 4*64
	if len(plan) < header || (len(plan)-header)%48 != 0 || manager == 0 || le.Uint64(plan) != 0x1314d5747 ||
		le.Uint64(plan[8:]) != manager || le.Uint64(plan[16:]) != 12 || le.Uint64(plan[24:]) != uint64((len(plan)-header)/48) {
		return nil, portal.ErrDenied
	}
	var rows [4][6]uint64
	n := 0
	for b := plan[header:]; len(b) > 0; b = b[48:] {
		var r [6]uint64
		if _, e := binary.Decode(b[:48], le, &r); e != nil {
			return nil, e
		}
		if r[5] == 0 {
			continue
		}
		if n == 4 || r[5] != 1 || r[2] != 4096 || r[3] != 3 || (r[1]|r[4])%4096 != 0 ||
			r[1] < 0x6000000 || r[1] >= 256<<20 || r[4] >= 256<<20 || r[0] != uint64(3-n/2) {
			return nil, portal.ErrDenied
		}
		rows[n] = r
		n++
	}
	if n != 4 || rows[0][1] >= rows[1][1] || rows[0][4] >= rows[1][4] {
		return nil, portal.ErrDenied
	}
	for i := range 2 {
		rows[i][0] = 2
		if rows[i] != rows[i+2] {
			return nil, portal.ErrDenied
		}
	}
	mapping := func(start uint64) w.Mapping {
		return w.Mapping{Mapping: ref(10, start), Backing: ref(11, start), Start: start, Length: 4096, Version: 1, OwnerGeneration: 1, Authorized: true, Coherent: true,
			Load32: func(off, version uint64) (uint32, error) {
				if off >= 4096 || off%4 != 0 || version != 1 {
					return 0, w.Denied
				}
				return load(start + off)
			}}
	}
	return &sharedPages{mapping(rows[0][4]), mapping(rows[1][4])}, nil
}

func (s *sharedWords) submit(q operation) (*sharedPair, error) {
	pages := s.pages.Load()
	if pages == nil || q.h != wordHandle || q.arg[2]&uint64(w.Private) != 0 {
		return nil, nil
	}
	v := q.arg
	inside := func(a uint64) bool { return a-pages.x.Start < 4096 || a-pages.y.Start < 4096 }
	if !inside(v[5]) && !(q.method == 3 && inside(v[6])) {
		return nil, nil
	}
	op := m.Op{Epoch: v[0], Serial: v[1]}
	if q.pid != 3 || op.Epoch != workerEpoch || !op.Valid() || op.Serial >= space || v[3] != 0 || q.limit != 0 {
		return nil, w.Denied
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	x, y := pages.x.Start+8, pages.y.Start+12
	if q.method == 1 {
		if q.sender != 1 || q.tid != 3 || v[2] != 0 || v[4] != 42 || v[5] != x || v[6] != 0 || len(q.in) != 0 ||
			s.movement.s.cfg.Local == 2 && m.Op(q.op) != op {
			return nil, w.Denied
		}
		if s.pair == nil {
			pair, err := s.bind(pages, op)
			if err != nil {
				return nil, err
			}
			s.pair = pair
		}
		if s.pair.wait != op {
			return nil, w.Denied
		}
		return s.pair, nil
	}
	if s.pair == nil || q.tid != 4 || q.sender != 2 || s.movement.s.cfg.Local != 2 || op == s.pair.wait {
		return nil, w.Denied
	}
	switch q.method {
	case 3:
		if s.pair.requeue.Valid() && s.pair.requeue != op || v[2] != uint64(w.Compare) || v[4] != 0 || v[5] != x || v[6] != y || len(q.in) != 8 || le.Uint64(q.in) != 42<<32|1 {
			return nil, w.Denied
		}
	case 2:
		if op == s.pair.requeue || !s.pair.moved || v[2] != 0 || v[4] != 1 || (v[5] != x && v[5] != y) || v[6] != 0 || len(q.in) != 0 {
			return nil, w.Denied
		}
	default:
		return nil, w.Denied
	}
	return s.pair, nil
}

func (s *sharedWords) bind(pages *sharedPages, op m.Op) (*sharedPair, error) {
	mv := s.movement
	cfg := mv.s.cfg
	base := mv.linked.Load()
	if base == nil || !cfg.Admit() {
		return nil, w.Denied
	}
	source := m.Peer{Node: 2, Boot: cfg.Peer(2)}
	dest := m.Peer{Node: 1, Boot: cfg.Peer(1)}
	x, err := pages.x.Key(pages.x.Start+8, false)
	if err != nil {
		return nil, err
	}
	y, err := pages.y.Key(pages.y.Start+12, false)
	if err != nil {
		return nil, err
	}
	// Separate serial ranges from regular web calls, local pairs and moves.
	pair := &sharedPair{sharedPages: pages, wait: op, control: m.Op{Epoch: source.Boot, Serial: 3*space + op.Serial}, queues: m.NewWordQueues(16)}
	grant := m.PairGrant{Source: source, Destination: dest, Operation: pair.control, Mode: 1, XGeneration: 1,
		Plan:   m.PreparePair{X: x, Y: y, YGen: 1, Move: 1, Compare: 42, Flags: 1},
		Roster: []m.Registration{{Waiter: m.Waiter{Wait: ref(7, op.Serial), Operation: op, Generation: 1}, Key: x, Version: 1, Expected: 42}}}
	self, other, key := source, dest, x
	if cfg.Local == 1 {
		self, other, key = dest, source, y
	}
	if err = pair.queues.Register(key, 1); err != nil {
		return nil, err
	}
	pair.session, err = m.NewPairSession(grant, self, pair.queues, mv.s.network, func() bool {
		return cfg.Admit() && cfg.Peer(1) == dest.Boot && cfg.Peer(2) == source.Boot
	})
	if err != nil {
		return nil, err
	}
	const sidBase = 4 * space
	var serial atomic.Uint64
	pair.delivery, err = m.NewPairDelivery(pair.session, m.DeliveryGrant{
		Actor: ref(12, 0).ID, Partition: ref(13, 0).ID, Branch: ref(14, 0).ID, Generation: 1, SID: sidBase + op.Serial,
		WakeEpoch: workerEpoch, Next: func() m.Op { return m.Op{Epoch: source.Boot, Serial: 5*space + serial.Add(1)} },
	})
	if err != nil {
		return nil, err
	}
	lookup := m.PairLookup(func(peer m.Peer, id m.Op) *m.PairSession {
		if peer == other && id == pair.control {
			return pair.session
		}
		return nil
	})
	chain := lookup.Configure(pair.delivery.Configure(*base))
	if cfg.Local == 1 {
		pair.observeReceipts(&chain, sidBase+op.Serial, cfg.Log)
	}
	mv.linked.Store(&chain)
	cfg.Log("GLENDA:WEB shared node=%d waiter=%d control=%d x=%d y=%d", cfg.Local, op.Serial, pair.control.Serial, pages.x.Start+8, pages.y.Start+12)
	return pair, nil
}

func (p *sharedPair) step(ctx context.Context, port *waitPort, now uint64, want m.Outcome) error {
	c := port.command
	switch c.Method {
	case 1:
		if p.moved {
			return port.ticket.TransferredWordStep(ctx, p.delivery, now, want)
		}
	case 2:
		if c.Address == p.y.Start+12 {
			return port.ticket.RemoteWake(ctx, p.delivery, p.y)
		}
	case 3:
		p.requeue = port.op
		return port.ticket.Requeue(p.queues, p.control, p.x, p.y, p.session.Driver(ctx))
	}
	return port.ticket.WordStep(p.queues, ref(7, port.op.Serial), 1, p.x, now, want)
}

// Observe only successful replies on the receiving node, after the real
// control/queue handlers have checked the request and applied the effect.
// Transport retries and Pending have no terminal delivery receipt.
func (p *sharedPair) observeReceipts(chain *portal.Config, sid uint64, log func(string, ...any)) {
	command, handle := chain.Command, chain.Handle
	chain.Command = func(ctx context.Context, peer portal.Peer, lane uint8, f portal.Frame) ([]byte, int32) {
		body, status := command(ctx, peer, lane, f)
		if status == 0 && m.Op(f.Op) == p.control && (f.Method == 72 || f.Method == 73) {
			if state, err := control.ParseState(body); err == nil {
				log("GLENDA:WEB shared pair control=%d method=%d phase=%d progress=%d", p.control.Serial, f.Method, state.Phase, state.Progress)
			}
		}
		return body, status
	}
	chain.Handle = func(ctx context.Context, peer portal.Peer, lane uint8, f portal.Frame) ([]byte, int32) {
		body, status := handle(ctx, peer, lane, f)
		if status == 0 && f.Kind == portal.Invoke && f.SID == sid {
			call, e := portal.ParseCall(f.Body)
			result, err := portal.ParseResult(body)
			if e == nil && err == nil && result.Business == 0 {
				var op m.Op
				switch f.Method {
				case 1:
					var waiter m.Waiter
					_, e = binary.Decode(call.Values, le, &waiter)
					op = waiter.Operation
				case 2:
					_, e = binary.Decode(call.Values, le, &op)
				}
				if e == nil && op.Valid() {
					log("GLENDA:WEB shared receipt control=%d method=%d serial=%d value=%d", p.control.Serial, f.Method, op.Serial, result.Value)
				}
			}
		}
		return body, status
	}
}
