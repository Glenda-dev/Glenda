package nginx

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"fmt"
	m "glenda/services/management/control/migration"
	"glenda/services/network/portal"
	"slices"
	"sync"
	"sync/atomic"
	"time"
)

// WebPlatform is the trusted local execution and mapping adapter on A or B.
type WebPlatform interface {
	m.Platform
	Unfreeze() error
	Drain() error
	State(stage, mode uint64, b []byte) error
}
type Image struct {
	Profile [8]uint64
	Build   [32]byte
	Backing [16]byte
	Point   uint64
	Plan    []byte
}
type Setup func(manager uint64, plan []byte) (WebPlatform, Image, error)
type Movement struct {
	faults             bool
	mount              mountReceipt
	growth             sync.Mutex
	transferVolume     MountChange
	draining, finished atomic.Bool
	s                  *Service
	app                [16]byte
	mode               uint8
	setup              Setup
	local              WebPlatform
	moves              [6]*m.Move
	linked             atomic.Pointer[portal.Config]
	linkedBase         portal.Config
	joined             [][4]uint64
	started            atomic.Bool
	ready              atomic.Bool
}

const planSerial = 1 << 53
const planCapacity = 16384

type envelope struct {
	App                 [16]byte
	Source, Target      portal.Peer
	Profile             [8]uint64
	Build               [32]byte
	Point, Mode, Length uint64
	Digest              [32]byte
}

func (s *Service) Movement(app [16]byte, mode uint8, setup Setup) (*Movement, error) {
	if app == [16]byte{} || mode != 4 && mode != 12 || setup == nil {
		return nil, portal.ErrDenied
	}
	s.authority.evacuating = mode == 12
	return &Movement{s: s, app: app, mode: mode, setup: setup}, nil
}
func (x *Movement) transfer(manager uint64) portal.Transfer {
	return portal.Transfer{Purpose: 4, Mode: 1, Bytes: uint64(binary.Size(envelope{}) + planCapacity), Context: portal.ID{Issuer: manager, Serial: planSerial}}
}
func isPlan(f portal.Frame) bool {
	return f.Kind == portal.Bulk && f.Internal && f.SID == 0 && f.Op.Serial == planSerial
}
func (x *Movement) Configure(base portal.Config) portal.Config {
	c := base
	selectConfig := func() portal.Config {
		if current := x.linked.Load(); current != nil {
			return *current
		}
		return base
	}
	pending := func(p portal.Peer, l uint8, f portal.Frame) bool {
		return x.s.cfg.Local == 2 && x.linked.Load() == nil && p.Node == 1 && p.Boot == f.Op.Epoch && l == portal.ControlLane && f.Kind == portal.Control && f.Internal && f.Method == 50
	}
	c.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if isSignal(f) {
			if x.mode == 12 && p.Node+x.s.cfg.Local == 3 && l == portal.BusinessLane && (p.Node == 1 || p.Boot == f.Op.Epoch) {
				return portal.Progress
			}
			return portal.Deny
		}
		if isPlan(f) || isState(f) {
			if l == portal.BusinessLane && p.Node+x.s.cfg.Local == 3 && (p.Node == 2 || p.Boot == f.Op.Epoch) {
				return portal.New
			}
			return portal.Deny
		}
		if pending(p, l, f) {
			return portal.New
		}
		if fn := selectConfig().Classify; fn != nil {
			return fn(p, l, f)
		}
		return portal.Deny
	}
	c.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if isSignal(f) {
			return x.mode == 12 && x.s.cfg.Local == 1 && p.Node == 2 && p.Boot == f.Op.Epoch && x.s.link(p) != nil && t == (portal.Transfer{Purpose: 4, Mode: 1, Bytes: 40, Context: portal.ID{Issuer: p.Boot, Serial: f.Op.Serial}})
		}
		if isState(f) {
			return x.s.cfg.Local == 2 && p.Node == 1 && p.Boot == f.Op.Epoch && x.s.link(p) != nil && t == stateTransfer(portal.ID{Issuer: p.Boot, Serial: f.Op.Serial})
		}
		if isPlan(f) {
			return x.s.cfg.Local == 2 && p.Node == 1 && p.Boot == f.Op.Epoch && x.s.link(p) != nil && x.linked.Load() == nil && t == x.transfer(p.Boot)
		}
		fn := selectConfig().Authorize
		return fn != nil && fn(p, f, t)
	}
	c.Command = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if pending(p, l, f) {
			return nil, -11
		}
		if fn := selectConfig().Command; fn != nil {
			return fn(ctx, p, l, f)
		}
		return nil, -5
	}
	if x.s.authority.shared != nil {
		c.Handle = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
			if fn := selectConfig().Handle; fn != nil {
				return fn(ctx, p, l, f)
			}
			return nil, -5
		}
		c.SealDigest = func(p portal.Peer, f portal.Frame, t portal.Transfer) [32]byte {
			if fn := selectConfig().SealDigest; fn != nil {
				return fn(p, f, t)
			}
			return [32]byte{}
		}
	}
	x.linkedBase = base
	return c
}

// Only the byte plan and registered ABI cross the connection. Local stop
// witnesses, CSpace roots, in-flight messages and Go objects never do.
func (x *Movement) exchange(ctx context.Context) (Image, uint64, error) {
	cfg := x.s.cfg
	a := x.s.network.Association(3 - cfg.Local)
	if a == nil || !cfg.Admit() || a.RecoveryOnly() {
		return Image{}, 0, fmt.Errorf("movement provider node=%d: %w", cfg.Local, portal.ErrDenied)
	}
	src, dst := a.Self(), a.Peer()
	if cfg.Local == 2 {
		src, dst = dst, src
	}
	if src.Node != 1 || dst.Node != 2 || src.Boot == 0 || dst.Boot == 0 {
		return Image{}, 0, fmt.Errorf("movement peers node=%d: %w", cfg.Local, portal.ErrDenied)
	}
	f := portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op{Epoch: src.Boot, Serial: planSerial}, Remaining: portal.Unlimited}
	t := x.transfer(src.Boot)
	var plan []byte
	var header envelope
	if cfg.Local == 2 {
		for {
			token, raw, e := a.TakeSealed(f, t)
			if e == nil {
				body := bytes.Clone(raw)
				if e = a.Finish(token); e != nil {
					return Image{}, 0, fmt.Errorf("plan transport node=%d: %w", cfg.Local, e)
				}
				n, e := binary.Decode(body, le, &header)
				if e != nil || header.App != x.app || header.Source != src || header.Target != dst || header.Mode != uint64(x.mode) || header.Length == 0 || header.Length > planCapacity {
					return Image{}, 0, fmt.Errorf("movement header node=%d: %w", cfg.Local, portal.ErrDenied)
				}
				plan = body[n : n+int(header.Length)]
				if sha256.Sum256(plan) != header.Digest || !bytes.Equal(body[n+len(plan):], make([]byte, planCapacity-len(plan))) {
					return Image{}, 0, fmt.Errorf("movement digest node=%d: %w", cfg.Local, portal.ErrDenied)
				}
				break
			}
			if e != portal.ErrDenied || x.s.link(src) != a {
				return Image{}, 0, fmt.Errorf("plan transport node=%d: %w", cfg.Local, e)
			}
			if e := delay(ctx, 5*time.Millisecond); e != nil {
				return Image{}, 0, fmt.Errorf("plan transport node=%d: %w", cfg.Local, e)
			}
		}
	}
	local, img, e := x.setup(src.Boot, plan)
	if e != nil {
		return Image{}, 0, fmt.Errorf("WebMovement: %w", e)
	}
	if img.Backing != x.app || img.Profile[0] != cfg.Machine || img.Build == [32]byte{} || img.Point == 0 || len(img.Plan) == 0 || len(img.Plan) > planCapacity {
		return Image{}, 0, fmt.Errorf("movement local image node=%d: %w", cfg.Local, portal.ErrDenied)
	}
	expected := envelope{x.app, src, dst, img.Profile, img.Build, img.Point, uint64(x.mode), uint64(len(img.Plan)), sha256.Sum256(img.Plan)}
	if cfg.Local == 2 {
		if header != expected || !bytes.Equal(img.Plan, plan) {
			return Image{}, 0, fmt.Errorf("movement binding node=%d: %w", cfg.Local, portal.ErrDenied)
		}
	} else {
		body := make([]byte, t.Bytes)
		n, e := binary.Encode(body, le, expected)
		if e != nil {
			return Image{}, 0, fmt.Errorf("plan transport node=%d: %w", cfg.Local, e)
		}
		copy(body[n:], img.Plan)
		if _, e = a.Copy(ctx, f, t, body); e != nil {
			return Image{}, 0, fmt.Errorf("plan transport node=%d: %w", cfg.Local, e)
		}
	}
	x.local = local
	cfg.Log("GLENDA:WEB plan node=%d app=%x manager=%d target=%d build=%x profile=%v pc=%#x bytes=%d digest=%x", cfg.Local, x.app, src.Boot, dst.Boot, img.Build, img.Profile, img.Point, len(img.Plan), expected.Digest)
	return img, src.Boot, nil
}
func (x *Movement) Run(ctx context.Context) error {
	if !x.started.CompareAndSwap(false, true) {
		return portal.ErrDuplicate
	}
	img, manager, e := x.exchange(ctx)
	if e != nil {
		return e
	}
	s := x.s
	cfg := s.cfg
	chain := x.linkedBase
	for _, tid := range []uint64{4, 5, 3, 2} {
		pid := uint64(3)
		if tid == 2 {
			pid = 2
		}
		c := m.MoveConfig{PID: pid, TID: tid, Point: img.Point, Local: cfg.Local, Platform: x.local, Profile: img.Profile, Build: img.Build, CPU: sha256.Sum256(img.Plan), ManagerEpoch: manager, App: x.app, Log: cfg.Log, Admit: cfg.Admit}
		c.Faults = x.faults
		if cfg.Local == 2 || tid == 5 {
			c.Dependency = x
			if x.faults {
				c.Dependency = interruptedDependency{x}
			}
		}
		if tid == 4 {
			c.Growth, _ = x.local.(memoryPlatform)
			c.ReplayMaps = cfg.ReplayMaps
		}
		if tid == 5 || tid == 3 {
			c.MapSequence = x.moves[4].MapSequence
			c.Joined = func(pid uint64, regs [][4]uint64) bool {
				return pid == 3 && slices.Equal(regs, x.moves[4].Updated(x.joined))
			}
		}
		mv, e := m.NewMove(c)
		if e != nil {
			return e
		}
		mv.Attach(s.network)
		chain = mv.Configure(chain)
		x.moves[tid] = mv
	}
	if shared := s.authority.shared; shared != nil {
		pages, err := sharedLayout(img.Plan, manager, cfg.LoadWord)
		if err != nil {
			return fmt.Errorf("shared Word layout: %w", err)
		}
		shared.pages.Store(pages)
	}
	x.linked.Store(&chain)
	if e = x.syncState(ctx, 4); e != nil {
		return fmt.Errorf("control stage 4: %w", e)
	}
	if e = x.moves[4].Run(ctx); e != nil {
		return fmt.Errorf("move pool TID 4: %w", e)
	}
	x.joined, e = x.local.Regions(3)
	if e != nil {
		return e
	}
	if cfg.Local == 1 {
		if e = x.local.Unfreeze(); e != nil {
			return e
		}
	}
	x.ready.Store(true)
	cfg.Log("GLENDA:WEB concurrent node=%d worker=3 event=3 remote=4 local=5", cfg.Local)
	return nil
}
