// Package pairtest exercises split Word queues in three actual cluster
// services. No register, wait, lock or decision belongs to the host driver.
package pairtest

import (
	"context"
	"encoding/binary"
	"fmt"
	"sync"
	"sync/atomic"
	"time"

	c "glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"glenda/services/management/system/node"
	w "glenda/services/management/wait"
	"glenda/services/network/portal"
)

const namespace uint64 = 0x5700000000000000
const comparisons uint32 = 6

var le = binary.LittleEndian

type Log func(string, ...any)
type Runner struct {
	mu      sync.Mutex
	n       atomic.Pointer[node.Node]
	self    uint64
	profile uint8
	log     Log
	config  *portal.Config
	cases   []*trial
	err     error
	inject  func(*trial)
}

type trial struct {
	wakeEpoch      uint64
	id             uint64
	me             c.Peer
	g              m.PairGrant
	q              *m.WordQueues
	s              *m.PairSession
	d              *m.PairDelivery
	x, y           w.Mapping
	word, reads    atomic.Uint32
	serial         atomic.Uint64
	log            Log
	lost72, lost73 atomic.Bool
	queries        atomic.Uint32
	done           chan error
}

func New(id uint64, profile uint8, log Log) *Runner {
	return &Runner{self: id, profile: profile, log: log}
}

func (r *Runner) Attach(n *node.Node) { r.n.Store(n) }

// Lazy setup also handles an admitted member calling before the local
// application's readiness loop has observed its second link.
func (r *Runner) setup() (*portal.Config, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.config != nil || r.err != nil {
		return r.config, r.err
	}
	n := r.n.Load()
	if n == nil {
		return nil, c.ErrAgain
	}
	view := n.View()
	var peers [4]c.Peer
	for i := uint64(1); i <= 3; i++ {
		v, ok := view.Lookup(i)
		if !ok || v.Boot == 0 {
			return nil, c.ErrAgain
		}
		peers[i] = c.Peer{Node: i, Boot: v.Boot}
	}
	local := peers[r.self]
	var cfg portal.Config
	lookup := make(map[c.Op]*trial)
	for i, target := range []uint64{2, 3, 3} {
		if r.self != 1 && r.self != target {
			continue
		}
		h := &trial{id: uint64(i + 1), me: local, log: r.log, q: m.NewWordQueues(32), done: make(chan error, 1)}
		h.provision(peers[1], peers[target], r.profile)
		if r.inject != nil {
			r.inject(h)
		}
		p := h.g.Plan
		key, generation, peer := p.X, h.g.XGeneration, h.g.Destination
		if r.self != 1 {
			key, generation, peer = p.Y, p.YGen, h.g.Source
		}
		if err := h.q.Register(key, generation); err != nil {
			r.err = err
			return nil, err
		}
		s, err := m.NewPairSession(h.g, local, h.q, n, func() bool { return n.Eligible(portal.Peer(peer)) })
		if err != nil {
			r.err = err
			return nil, err
		}
		h.s = s
		h.d, err = m.NewPairDelivery(s, m.DeliveryGrant{
			WakeEpoch: h.wakeEpoch,
			Actor:     h.ref(201).ID, Partition: h.ref(202).ID, Branch: h.ref(203).ID, Generation: 1, SID: namespace + h.id,
			Next: func() c.Op { return h.op(1000 + h.serial.Add(1)) },
		})
		if err != nil {
			r.err = err
			return nil, err
		}
		cfg = h.d.Configure(cfg)
		lookup[h.g.Operation] = h
		r.cases = append(r.cases, h)
	}
	authority := m.PairLookup(func(peer c.Peer, op c.Op) *m.PairSession {
		if v := lookup[op]; v != nil && (peer == v.g.Source || peer == v.g.Destination) {
			return v.s
		}
		return nil
	})
	cfg = authority.Configure(cfg)
	base := cfg.Command
	cfg.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		body, status := base(ctx, p, l, f)
		h := lookup[c.Op(f.Op)]
		if h == nil || c.Peer(p) != h.g.Source || status != 0 {
			return body, status
		}
		return h.after(f.Method, body)
	}
	r.config = &cfg
	return r.config, nil
}

func (r *Runner) Config() portal.Config {
	return portal.Config{
		Classify: func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
			cfg, e := r.setup()
			if e != nil {
				return portal.Deny
			}
			return cfg.Classify(p, l, f)
		},
		Authorize: func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
			cfg, e := r.setup()
			return e == nil && cfg.Authorize(p, f, t)
		},
		SealDigest: func(p portal.Peer, f portal.Frame, t portal.Transfer) [32]byte {
			cfg, e := r.setup()
			if e != nil {
				return [32]byte{}
			}
			return cfg.SealDigest(p, f, t)
		},
		Command: func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
			cfg, e := r.setup()
			if e != nil {
				return nil, -11
			}
			return cfg.Command(ctx, p, l, f)
		},
		Handle: func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
			cfg, e := r.setup()
			if e != nil || cfg.Handle == nil {
				return nil, -5
			}
			return cfg.Handle(ctx, p, l, f)
		},
	}
}

func (r *Runner) Run(ctx context.Context) error {
	if _, err := r.setup(); err != nil {
		return err
	}
	for _, h := range r.cases {
		var err error
		if r.self == 1 {
			err = h.run(ctx)
		} else {
			select {
			case err = <-h.done:
			case <-ctx.Done():
				err = ctx.Err()
			}
		}
		if err != nil {
			return fmt.Errorf("case %d: %w", h.id, err)
		}
	}
	return nil
}

func (h *trial) ref(i uint64) c.Ref { return c.Ref{ID: c.ID{Issuer: namespace + h.id, Serial: i}} }
func (h *trial) op(i uint64) c.Op {
	return c.Op{Epoch: h.g.Source.Boot, Serial: namespace + (h.id << 32) + i}
}
func (h *trial) abort() bool { return h.id == 3 }

func (h *trial) provision(src, dst c.Peer, profile uint8) {
	h.g.Source, h.g.Destination = src, dst
	x, y := uint64(10), uint64(20)
	if h.id != 1 {
		x, y = y, x
	}
	h.word.Store(42)
	h.x = w.Mapping{Start: 4096, Length: 4096, Mapping: h.ref(1), Backing: h.ref(x), Version: 7, OwnerGeneration: 8, Authorized: true, Coherent: true,
		Load32: func(off, v uint64) (uint32, error) {
			if off != 0 || v != 7 {
				return 0, w.Denied
			}
			h.reads.Add(1)
			return h.word.Load(), nil
		}}
	h.y = w.Mapping{Start: 8192, Length: 4096, Mapping: h.ref(2), Backing: h.ref(y), Version: 8, OwnerGeneration: 9, Authorized: true, Coherent: true}
	p := m.PreparePair{YGen: 9, Wake: 1, Move: 3, Compare: 42, Flags: 1}
	p.X, _ = h.x.Key(h.x.Start, false)
	p.Y, _ = h.y.Key(h.y.Start, false)
	h.g.Plan, h.g.XGeneration, h.g.Operation = p, 8, h.op(1)
	h.g.Mode = 1
	if profile == 1 {
		h.g.Mode = 2
		if h.id == 2 {
			h.g.Mode = 3
		}
	}
	for i := uint64(1); i <= 4; i++ {
		h.g.Roster = append(h.g.Roster, h.registration(i))
	}
}

func (h *trial) registration(i uint64) m.Registration {
	deadline := uint64(1000)
	if i >= 2 && i <= 4 && !h.abort() {
		deadline = 5
	}
	return m.Registration{Waiter: m.Waiter{Wait: h.ref(100 + i), Operation: h.op(100 + i), Generation: 5},
		Key: h.g.Plan.X, Version: 8, Expected: 42, Deadline: deadline}
}

func (h *trial) unrelated() error {
	z := m.Key{Base: h.ref(90), Scope: 2}
	r := m.Registration{Waiter: m.Waiter{Wait: h.ref(91), Operation: h.op(91), Generation: 1}, Key: z, Version: 1, Expected: 42}
	if err := h.q.Register(z, 1); err != nil {
		return err
	}
	if _, err := h.q.Begin(r); err != nil {
		return err
	}
	if _, err := h.q.Wake(h.op(92), z, 1, 1); err != c.ErrAgain {
		return fmt.Errorf("wake overtook comparison: %v", err)
	}
	if out, err := h.q.Complete(r, h.word.Load()); err != nil || out != m.Woken {
		return fmt.Errorf("comparison lost: %v %v", out, err)
	}
	if n, err := h.q.Wake(h.op(92), z, 1, 1); err != nil || n != 1 {
		return fmt.Errorf("wake receipt: %d %v", n, err)
	}
	return nil
}

func retry(ctx context.Context, f func() error) error {
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		e := f()
		if e != c.ErrAgain && e != portal.RemoteError(-11) && e != portal.ErrCredit {
			return e
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(5 * time.Millisecond):
		}
	}
}
