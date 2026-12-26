//go:build glenda

package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	c "glenda/services/management/control"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
	"glenda/services/storage/remote"
	"glenda/tests/cluster/flowtest"
	"sync"
	"time"
)

const cutSpace uint64 = 0x5600000000000000
const cutCases = 16

var errHeld = errors.New("cuts: service stopped at journal boundary")

type controlCuts struct {
	mu             sync.Mutex
	self           uint64
	profile        uint8
	hold, resume   bool
	disk           remote.Volume
	n              *node.Node
	peers, initial [4]c.Peer
	armed          bool
	announced      [4]uint64
	directory      c.Directory
	domain         *c.Domain
	provider       *c.Provider
	interrupted    interruptedBudget
	resource       *c.Resource
	page           [4096]byte
	drained        bool
	cases          [cutCases]*cutCase
	target         chan int
}

func configureCuts(cfg *node.Config, disk remote.Volume) (*controlCuts, error) {
	if disk == nil || cfg.Self < 1 || cfg.Self > 3 {
		return nil, c.ErrInvalid
	}
	x := &controlCuts{self: cfg.Self, profile: cfg.Profile, disk: disk, target: make(chan int, cutCases)}
	x.directory.Verify = func(p c.Peer, q c.Request) bool {
		return p == q.Owner && q.Object == cutRef(500+p.Node) && q.OwnerGen >= 1 && q.OwnerGen <= 3
	}
	cfg.Business.Classify = func(_ portal.Peer, l uint8, f portal.Frame) portal.Class {
		if !f.Internal || f.SID != 0 || f.Op.Serial>>56 != cutSpace>>56 {
			return portal.Deny
		}
		if l == portal.BusinessLane && f.Kind == portal.Bulk {
			if f.Method == portal.Status || f.Method == portal.Release {
				return portal.Progress
			}
			return portal.New
		}
		if l == portal.ControlLane && f.Kind == portal.Control {
			switch f.Method {
			case 2, 5, 6, 7, 13, 22, 23, 24, 30:
				return portal.Progress
			case 3, 4, 10, 11, 12, 20, 21, 31:
				return portal.New
			}
		}
		return portal.Deny
	}
	cfg.Business.Authorize = func(peer portal.Peer, f portal.Frame, t portal.Transfer) bool {
		x.mu.Lock()
		defer x.mu.Unlock()
		if !x.armed || c.Peer(peer) != x.peers[1] || f.Op.Epoch != peer.Boot {
			return false
		}
		if x.self == 3 {
			return c.Op(f.Op) == x.op(51) && t == x.window() && x.resource.CanUse(cutRef(41).ID, 1, x.peers[3], 4)
		}
		i := f.Op.Serial - cutSpace - 100
		return x.self == 2 && i < cutCases && t == x.cases[i].transfer()
	}
	cfg.Business.Command = x.command
	if cfg.Fresh {
		flowtest.Configure(cfg, func() *portal.Association {
			x.mu.Lock()
			defer x.mu.Unlock()
			if !x.armed {
				return nil
			}
			return x.n.Association(1)
		}, logf)
	}
	return x, nil
}
func (x *controlCuts) attach(n *node.Node) { x.n = n }
func cutRef(i uint64) c.Ref                { return c.Ref{ID: c.ID{Issuer: cutSpace, Serial: i}} }
func (x *controlCuts) op(i uint64) c.Op    { return c.Op{Epoch: x.initial[1].Boot, Serial: cutSpace + i} }
func (x *controlCuts) local(slot uint64, prior bool) (c.Local, error) {
	d, e := remote.CutStore(x.disk, slot)
	if e != nil {
		return c.Local{}, e
	}
	return c.Local{Disk: d, Fresh: !prior, Cluster: x.n.View().Cluster, Self: x.peers[x.self],
		Authorize: func(p c.Peer, q c.Request) bool {
			return p.Valid() && p.Node < 4 && p == x.peers[p.Node] && q.Op.Epoch == x.initial[1].Boot && q.Op.Serial>>56 == cutSpace>>56
		},
		Admit: func(p c.Peer, q c.Request) bool {
			return p.Valid() && p.Node < 4 && x.peers[p.Node] == p && x.initial == x.peers && x.n.Eligible(portal.Peer(p))
		}}, nil
}
func (x *controlCuts) openBudget(prior bool) error {
	l, e := x.local(1, prior)
	if e != nil {
		return e
	}
	if x.self == 3 {
		x.provider, e = c.OpenProvider(l, cutRef(2), 1, [4]uint64{1}, x)
	} else {
		x.domain, e = c.OpenDomain(l, cutRef(1), 1, [4]uint64{64}, [4]uint64{32})
	}
	return e
}
func (x *controlCuts) open() error {
	x.mu.Lock()
	defer x.mu.Unlock()
	v := x.n.View()
	for id := uint64(1); id <= 3; id++ {
		peer, ok := v.Lookup(id)
		if !ok || peer.Boot == 0 {
			return c.ErrAgain
		}
		x.peers[id] = c.Peer{Node: id, Boot: peer.Boot}
	}
	x.initial = x.peers
	l, e := x.local(0, x.resume)
	if e != nil {
		return e
	}
	history, e := c.OpenStore(l, "cuts", cutRef(500), x.peers)
	if e != nil {
		return e
	}
	x.initial, e = history.Load()
	if e != nil {
		return e
	}
	if x.resume {
		for i := 1; i <= 3; i++ {
			if x.initial[i].Boot == 0 || x.initial[i].Node != uint64(i) || x.initial[i].Boot == x.peers[i].Boot {
				return c.ErrDenied
			}
		}
	}
	if e = x.openBudget(x.resume); e != nil {
		return e
	}
	if x.hold || x.resume {
		if e = x.openInterruptedBudget(); e != nil {
			return e
		}
	}
	if x.self == 3 {
		l, e = x.local(2, x.resume)
		if e != nil {
			return e
		}
		x.resource, e = c.OpenResource(l, cutRef(3), 1, x)
		if e != nil {
			return e
		}
	}
	for i := range x.cases {
		s := &cutCase{x: x, i: i, root: cutRef(uint64(100 + i)), vol: cutRef(uint64(200 + i)), op: x.op(uint64(100 + i))}
		if e = s.open(x.resume); e != nil {
			return e
		}
		x.cases[i] = s
	}
	x.armed = true
	return nil
}
func (x *controlCuts) command(_ context.Context, peer portal.Peer, _ uint8, f portal.Frame) ([]byte, int32) {
	q, e := c.ParseRequest(f.Method, c.Op(f.Op), f.Body)
	if e != nil {
		return nil, -7
	}
	x.mu.Lock()
	defer x.mu.Unlock()
	if !x.armed {
		return nil, -11
	}
	p := c.Peer(peer)
	if p.Node < 1 || p.Node > 3 || p != x.peers[p.Node] {
		return nil, -5
	}
	var out []byte
	switch {
	case q.Method == 2 && q.Op.Epoch == p.Boot:
		out, e = x.directory.Handle(p, q)
		if e == nil {
			x.announced[p.Node] = q.OwnerGen
		}
	case x.resume:
		return nil, -5
	case x.hold && q.Op.Serial >= cutSpace+budgetStart && q.Op.Serial < cutSpace+budgetStart+100:
		out, e = x.handleInterruptedBudget(p, q)
	case q.Object == cutRef(1) && x.self == 2 && p == x.peers[1]:
		out, e = x.domain.Handle(p, q)
		if e == nil && q.Method == 10 {
			e = x.openBudget(true)
		}
	case q.Object == cutRef(2) && x.self == 3 && p == x.peers[1]:
		out, e = x.provider.Handle(p, q)
		if e == nil && q.Method == 12 {
			if e = x.openBudget(true); e == nil && x.provider.Consume(p, c.Op{Epoch: q.Reservations[0].Issuer, Serial: q.Reservations[0].Serial}) == nil {
				e = c.ErrInvalid
			}
		}
	case q.Object == cutRef(3) && x.self == 3 && p == x.peers[1]:
		out, e = x.branch(p, q)
	default:
		i := q.Op.Serial - cutSpace - 100
		if i >= cutCases || q.Op != x.cases[i].op {
			return nil, -5
		}
		out, e = x.cases[i].handle(p, q)
	}
	switch e {
	case nil:
		return out, 0
	case errHeld:
		return nil, -20
	case c.ErrAgain:
		return nil, -11
	case c.ErrDenied:
		return nil, -5
	}
	logf("GLENDA:CUTS rejected id=%d peer=%d method=%d op=%d error=%v", x.self, p.Node, q.Method, q.Op.Serial, e)
	return nil, -7
}
func (x *controlCuts) call(ctx context.Context, id uint64, q c.Request) (c.State, error) {
	var result c.State
	for {
		b, e := x.n.Control(ctx, id, q)
		if e == nil {
			if q.Method == 2 || q.Method == 3 || q.Method == 4 {
				return result, nil
			}
			return c.ParseState(b)
		}
		if x.hold && errors.Is(e, portal.RemoteError(-20)) {
			// This fixture leaves the service sealed until the machines
			// restart. The peer's UNKNOWN alone never proves a cut fired.
			return result, errHeld
		}
		if !errors.Is(e, portal.RemoteError(-11)) {
			return result, fmt.Errorf("cuts to=%d method=%d op=%x: %w", id, q.Method, q.Op.Serial, e)
		}
		select {
		case <-ctx.Done():
			return result, ctx.Err()
		case <-time.After(25 * time.Millisecond):
		}
	}
}

// A participant advertises only its own diagnostic object's generation.
func (x *controlCuts) barrier(ctx context.Context, stage uint64) error {
	for i := uint64(1); i <= 3; i++ {
		if i == x.self {
			continue
		}
		owner := x.peers[x.self]
		_, e := x.call(ctx, i, c.Request{Method: 2, Object: cutRef(500 + x.self), Op: c.Op{Epoch: owner.Boot, Serial: cutSpace + 700 + stage}, Expected: stage, Owner: owner, OwnerGen: stage})
		if e != nil {
			return e
		}
	}
	for {
		x.mu.Lock()
		ready := true
		for i := uint64(1); i <= 3; i++ {
			if i != x.self && x.announced[i] < stage {
				ready = false
			}
		}
		x.mu.Unlock()
		if ready {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(25 * time.Millisecond):
		}
	}
}
func (x *controlCuts) run(ctx context.Context) error {
	if e := x.n.WaitFresh(ctx); e != nil {
		return e
	}
	if e := x.open(); e != nil {
		return fmt.Errorf("cuts open: %w", e)
	}
	if e := x.barrier(ctx, 1); e != nil {
		return e
	}
	logf("GLENDA:CUTS armed id=%d boot=%d", x.self, x.peers[x.self].Boot)
	if x.resume {
		if e := x.recover(); e != nil {
			return e
		}
	} else {
		if x.self == 1 {
			if e := x.budget(ctx); e != nil {
				return fmt.Errorf("quota: %w", e)
			}
			if x.hold {
				if e := x.interruptBudget(ctx); e != nil {
					return fmt.Errorf("quota interruption: %w", e)
				}
			}
			if e := x.revoke(ctx); e != nil {
				return fmt.Errorf("revoke: %w", e)
			}
		}
		if e := x.barrier(ctx, 2); e != nil {
			return e
		}
		if e := x.runCases(ctx); e != nil {
			return e
		}
	}
	if e := x.barrier(ctx, 3); e != nil {
		return e
	}
	if err := x.audit(); err != nil {
		return fmt.Errorf("cuts audit: %w", err)
	}
	phase := "complete"
	if x.hold {
		phase = "paused"
	}
	logf("GLENDA:CUTS %s id=%d boot=%d", phase, x.self, x.peers[x.self].Boot)
	return nil
}

func (x *controlCuts) Available(peer c.Peer, q c.Request) bool {
	return peer == x.peers[1] && q.Target == x.peers[2] && q.Amount == 1 && q.Unit == 1 && q.Plan == cutRef(30).ID && x.page[0] == 0
}

// The exercise deliberately withholds the independent execution permit.
func (x *controlCuts) Permit(c.Peer, c.Request) bool              { return false }
func (x *controlCuts) UnusedOrStopped(_ c.Peer, _ c.Request) bool { return x.page[0] == 0 }
func (x *controlCuts) budget(ctx context.Context) error {
	a, b := x.peers[1], x.peers[2]
	q := c.Request{Method: 10, Op: x.op(10), Object: cutRef(1), Expected: 1, Unit: 1, Amount: 8, From: a, To: b}
	if _, e := x.domain.Hold(q); e != nil {
		return e
	}
	if e := x.openBudget(true); e != nil {
		return e
	}
	first, e := x.call(ctx, 2, q)
	if e != nil {
		return e
	}
	second, e := x.call(ctx, 2, q)
	if e != nil || first != second || second.Progress != 8 {
		return fmt.Errorf("repeat receipt %v %v %v", first, second, e)
	}
	for range 2 {
		if e = x.domain.Received(b, q, second); e != nil {
			return e
		}
	}
	if x.domain.Available()[0] != 24 {
		return c.ErrInvalid
	}
	q.Amount++
	if _, e = x.call(ctx, 2, q); !errors.Is(e, portal.RemoteError(-5)) {
		return fmt.Errorf("changed amount %v", e)
	}
	if _, e = x.domain.Hold(q); e == nil {
		return c.ErrDenied
	}
	q = c.Request{Method: 11, Plan: cutRef(30).ID, Expected: 1, Object: cutRef(2), Unit: 1, Amount: 1, Target: b}
	type offer struct {
		op  c.Op
		err error
	}
	results := make(chan offer, 2)
	for i := uint64(21); i <= 22; i++ {
		q := q
		q.Op = x.op(i)
		go func() { _, err := x.n.Control(ctx, 3, q); results <- offer{q.Op, err} }()
	}
	r, s := <-results, <-results
	if r.err != nil {
		r, s = s, r
	}
	if r.err != nil || !errors.Is(s.err, portal.RemoteError(-11)) {
		return fmt.Errorf("last unit %v %v", r.err, s.err)
	}
	lock := c.Request{Method: 12, Object: q.Object, Op: x.op(23), Expected: 1, Plan: q.Plan, Reservations: []c.ID{{Issuer: r.op.Epoch, Serial: r.op.Serial}}}
	st, e := x.call(ctx, 3, lock)
	if e != nil || st.Phase != c.Decided {
		return fmt.Errorf("provider lock %v %v", st, e)
	}
	st, e = x.call(ctx, 3, c.Request{Method: 7, Object: q.Object, Expected: 1, Op: r.op, Family: c.Reserve})
	if e != nil || st.Phase != c.Decided {
		return fmt.Errorf("lost lock %v %v", st, e)
	}
	release := c.Request{Method: 13, Object: q.Object, Op: r.op, Expected: 1, Plan: q.Plan}
	for range 2 {
		st, e = x.call(ctx, 3, release)
		if e != nil || st.Phase != c.Aborted {
			return fmt.Errorf("release %v %v", st, e)
		}
	}
	logf("GLENDA:CUTS quota id=1 source=24 duplicate=stable changed=denied last=1 permit=withheld release=once")
	return nil
}
func (x *controlCuts) window() portal.Transfer {
	op := x.op(51)
	return portal.Transfer{Purpose: 4, Mode: 1 + uint16(x.profile), Bytes: 4096, Context: portal.ID{Issuer: op.Epoch, Serial: op.Serial}}
}
func cutFrame(op c.Op) portal.Frame {
	return portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(op), Remaining: portal.Unlimited}
}
func (x *controlCuts) Register(peer c.Peer, q c.Request) ([]c.Path, error) {
	if !x.Prepared(peer, q) || q.Bind.Branch.Issuer != cutSpace || q.Bind.Branch.Serial < 41 || q.Bind.Branch.Serial > 43 {
		return nil, c.ErrDenied
	}
	path := c.Path{Holder: q.Point, Range: q.Object, AccessGen: 1, Path: c.Entry}
	if x.profile == 1 && q.Bind.Branch == cutRef(41).ID {
		path.Path = c.RDMA
		path.Bytes = 4096
	}
	return []c.Path{{Holder: q.Receiver, Range: q.Object, AccessGen: 1, Path: c.Pending}, path}, nil
}
func (x *controlCuts) Prepared(peer c.Peer, q c.Request) bool {
	return peer == x.peers[1] && q.Receiver == peer && q.Point == x.peers[3] && q.Bind.BranchGen == 1 && q.Bind.Protocol == "glenda.net.stream.Streams@1.0.0" && len(q.Bind.Methods) == 1 && q.Bind.Methods[0] == 4 && x.Bound(q)
}
func (x *controlCuts) Bound(q c.Request) bool {
	link := x.n.Association(1)
	return link != nil && link.Peer() == portal.Peer(x.peers[1]) && q.Bind.Actor == cutRef(44).ID && q.Bind.Partition == cutRef(45).ID
}
func (x *controlCuts) Verify(peer c.Peer, q c.Request) bool {
	ev := q.Evidence
	return ev.Issuer == cutRef(peer.Node).ID && ev.Holder == peer && ev.Range == cutRef(3) && ev.AccessGen == 1 && ev.Kind == 1 && ev.Record == cutRef(ev.Branch.Serial+1000*peer.Node).ID &&
		(peer == x.peers[1] && ev.Path == c.Pending || peer == x.peers[3] && x.drained && (ev.Path == c.Entry || x.profile == 1 && ev.Path == c.RDMA && ev.Bytes == 4096))
}
func (x *controlCuts) branch(peer c.Peer, q c.Request) ([]byte, error) {
	if q.Method != 3 && q.Method != 4 && q.Method != 5 && q.Method != 6 && q.Method != 7 {
		return nil, c.ErrDenied
	}
	result, e := x.resource.Handle(peer, q)
	if e != nil || q.Method != 6 {
		return result, e
	}
	if !x.drained {
		a := x.n.Association(1)
		if a == nil {
			return nil, c.ErrDenied
		}
		token, data, e := a.TakeSealed(cutFrame(x.op(51)), x.window())
		if e == portal.ErrDenied && x.profile == 1 {
			// An outstanding registration is not evidence of a completed drain.
			return result, nil
		}
		if e != nil || !bytes.Equal(data, bytes.Repeat([]byte{0x56}, 4096)) {
			return nil, c.ErrDenied
		}
		if e = a.Finish(token); e != nil {
			return nil, e
		}
		x.drained = true
		logf("GLENDA:CUTS window id=3 mode=%d stage=consumed bytes=%d", x.window().Mode, len(data))
	}
	if x.resource.CanUse(cutRef(41).ID, 1, x.peers[3], 4) || x.resource.CanUse(cutRef(42).ID, 1, x.peers[3], 4) || !x.resource.CanUse(cutRef(43).ID, 1, x.peers[3], 4) {
		return nil, c.ErrDenied
	}
	q.Evidence.Holder = x.peers[3]
	q.Evidence.Path = c.Entry
	if x.profile == 1 && q.Evidence.Branch == cutRef(41).ID {
		q.Evidence.Path = c.RDMA
		q.Evidence.Bytes = 4096
	}
	q.Evidence.Issuer = cutRef(3).ID
	q.Evidence.Record = cutRef(q.Evidence.Branch.Serial + 3000).ID
	return x.resource.Handle(x.peers[3], q)
}
func (x *controlCuts) revoke(ctx context.Context) error {
	a := x.n.Association(3)
	if a == nil {
		return portal.ErrClosed
	}
	root := cutRef(3)
	var activate c.Request
	for _, id := range []uint64{41, 43, 42} {
		q := c.Request{Method: 3, Expected: 1, Object: root, Op: x.op(id), Receiver: x.peers[1], Point: x.peers[3], Bind: c.Binding{Actor: cutRef(44).ID, Partition: cutRef(45).ID, Branch: cutRef(id).ID, BranchGen: 1, Object: root, OwnerGen: 1, Protocol: "glenda.net.stream.Streams@1.0.0", Methods: []uint32{4}}}
		if id == 42 {
			q.Parent = cutRef(41).ID
			q.ParentGen = 1
		}
		if _, e := x.call(ctx, 3, q); e != nil {
			return e
		}
		activate = c.Request{Method: 4, Expected: 1, Object: root, Op: q.Op, Branch: q.Bind.Branch, BranchGen: 1, Point: q.Point}
		if id != 42 {
			if _, e := x.call(ctx, 3, activate); e != nil {
				return e
			}
		}
	}
	f := cutFrame(x.op(51))
	report := func(i uint64) (c.State, error) {
		evidence := c.Evidence{Branch: cutRef(i).ID, Holder: x.peers[1], Range: root, AccessGen: 1, Path: c.Pending, Kind: 1, Issuer: cutRef(1).ID, Record: cutRef(1000 + i).ID}
		return x.call(ctx, 3, c.Request{Method: 6, Expected: 1, Object: root, Op: x.op(i + 10), Evidence: evidence})
	}
	revoke := func(token portal.Token) error {
		blocked, err := flowtest.Begin(ctx, x.n, a, logf)
		if err != nil {
			return fmt.Errorf("stall data: %w", err)
		}
		for i := uint64(41); i <= 42; i++ {
			close := c.Request{Method: 5, Expected: 1, Object: root, Op: x.op(i + 10), Branch: cutRef(i).ID, BranchGen: 1}
			st, e := x.call(ctx, 3, close)
			if e != nil || st.Phase != c.Draining || st.Progress != 2*(43-i) {
				return fmt.Errorf("close %d %v %v", i, st, e)
			}
		}
		if _, e := x.call(ctx, 3, activate); !errors.Is(e, portal.RemoteError(-5)) {
			return fmt.Errorf("late activate %v", e)
		}
		if x.profile == 1 {
			for i := uint64(41); i <= 42; i++ {
				state, e := report(i)
				if e != nil || state.Phase != c.Draining {
					return fmt.Errorf("partial drain %d: %v %v", i, state, e)
				}
			}
			state, e := x.call(ctx, 3, c.Request{Method: 7, Expected: 1, Object: root, Op: x.op(51), Family: c.Branch})
			if e != nil || state.Phase != c.Draining || state.Progress != 2 {
				return fmt.Errorf("open window %v %v", state, e)
			}
		}
		logf("GLENDA:FLOW A revocation source=%d parent=41 child=42 late=denied held=2/2", a.Self().Boot)
		if err = blocked.End(ctx); err != nil {
			return fmt.Errorf("drain data: %w", err)
		}
		if x.profile == 1 {
			phase, n, e := a.Status(ctx, f, portal.BusinessLane, token)
			if e != nil || phase != 1 || n != 0 {
				return fmt.Errorf("unsealed token %d %d %v", phase, n, e)
			}
			logf("GLENDA:CUTS window id=1 mode=2 stage=writable branch=draining missing=2")
		}
		return nil
	}
	data := bytes.Repeat([]byte{0x56}, 4096)
	var token portal.Token
	var e error
	if x.profile == 1 {
		token, e = a.DirectWritePending(ctx, f, x.window(), data, revoke)
	} else {
		token, e = a.Copy(ctx, f, x.window(), data)
		if e == nil {
			e = revoke(token)
		}
	}
	if e != nil {
		return e
	}
	phase, n, e := a.Status(ctx, f, portal.BusinessLane, token)
	if e != nil || phase != 2 || n != 4096 {
		return fmt.Errorf("staged token %d %d %v", phase, n, e)
	}
	logf("GLENDA:CUTS window id=1 mode=%d stage=sealed bytes=%d", x.window().Mode, n)
	for i := uint64(41); i <= 42; i++ {
		if _, e = report(i); e != nil {
			return e
		}
	}
	st, e := x.call(ctx, 3, c.Request{Method: 7, Expected: 1, Object: root, Op: x.op(51), Family: c.Branch})
	if e != nil || st.Phase != c.Settled {
		return fmt.Errorf("revoke proof %v %v", st, e)
	}
	if e = a.Release(ctx, f, portal.BusinessLane, token); e != nil {
		return e
	}
	logf("GLENDA:CUTS revoke id=1 paths=4 partial=blocked late=denied independent=active mode=%d", x.window().Mode)
	return nil
}

var cutNames = [8]string{"prepare", "seal", "commit", "accept", "external", "grant", "activate", "receipt"}

// A single service Save can lose either the update or only its return.
// Never continue through an ambiguous journal. Reconstruct the service
// from disk and require a retry with precisely the same command.
type cutDisk struct {
	c.Disk
	armed, after, fired bool
}

func (d *cutDisk) Save(b []byte) error {
	if !d.armed {
		return d.Disk.Save(b)
	}
	d.armed = false
	if d.after {
		if e := d.Disk.Save(b); e != nil {
			return e
		}
	}
	d.fired = true
	return c.ErrDisk
}

type cutCase struct {
	x                  *controlCuts
	i                  int
	root, vol          c.Ref
	op                 c.Op
	owner              *c.Owner
	volume             *c.Volume
	journal            *cutDisk
	injected, launched bool
	phase              uint32
}

func (s *cutCase) initial() c.Session {
	return c.Session{Volume: s.vol, Writer: s.x.initial[1], Mount: s.root, MountGen: 7, Generation: 40}
}
func (s *cutCase) open(prior bool) error {
	l, e := s.x.local(uint64(4+s.i), prior)
	if e != nil {
		return e
	}
	s.journal = &cutDisk{Disk: l.Disk, after: s.i%2 == 1}
	l.Disk = s.journal
	if s.x.self == 3 {
		s.volume, e = c.OpenVolume(l, s.initial(), cutDevice{s})
	} else {
		s.owner, e = c.OpenOwner(l, s.root, s.x.initial[1], 7, s)
	}
	return e
}
func (s *cutCase) arm(index int) {
	if !s.injected && index == s.i/2 {
		s.journal.armed = true
	}
}
func (s *cutCase) restart(e error) error {
	if e != c.ErrDisk || !s.journal.fired {
		return e
	}
	s.injected = true
	if s.x.hold {
		logf("GLENDA:CUTS held id=%d point=%s persisted=%t op=%d:%d", s.x.self, cutNames[s.i/2], s.i%2 == 1, s.op.Epoch, s.op.Serial)
		return errHeld
	}
	if e = s.open(true); e != nil {
		return e
	}
	logf("GLENDA:CUTS reopen id=%d point=%s persisted=%t", s.x.self, cutNames[s.i/2], s.i%2 == 1)
	return c.ErrAgain
}
func (s *cutCase) transfer() portal.Transfer {
	return portal.Transfer{Purpose: 4, Mode: 1, Bytes: 512, Context: portal.ID{Issuer: s.op.Epoch, Serial: s.op.Serial}}
}
func (s *cutCase) record() []byte {
	data := make([]byte, 512)
	copy(data, "GLENDA-CUTS")
	binary.LittleEndian.PutUint64(data[16:], s.op.Epoch)
	binary.LittleEndian.PutUint64(data[24:], s.op.Serial)
	return data
}
func (s *cutCase) Prepare(q c.Request) bool {
	t := q.Transfer
	return q.Op == s.op && t.From == s.x.initial[1] && t.To == s.x.initial[2] && t.NewGen == 8 && t.Schema == "glenda.test.Cuts@1.0.0" && len(t.External) == 1 && t.External[0] == s.vol
}
func (s *cutCase) Block(peer c.Peer, q c.Request) ([]byte, error) {
	a := s.x.n.Association(peer.Node)
	if a == nil || a.Peer() != portal.Peer(peer) {
		return nil, c.ErrDenied
	}
	token := portal.Token(q.Data)
	b, e := a.Take(token, cutFrame(s.op), s.transfer())
	if e != nil {
		return nil, e
	}
	out := bytes.Clone(b)
	return out, a.Finish(token)
}
func (s *cutCase) Validate(_ c.Transfer, blocks [][]byte) bool {
	return len(blocks) == 1 && bytes.Equal(blocks[0], s.record())
}
func (s *cutCase) Quiesce(r c.Ref, g uint64) error {
	if s.x.self != 1 || s.root != r || g != 7 || s.owner.Serving(7) {
		return c.ErrDenied
	}
	return s.x.disk.Sync()
}
func (s *cutCase) External(q c.Request, r c.Ref, phase uint32) bool {
	return q.Op == s.op && r == s.vol && s.phase == phase
}
func (s *cutCase) Ready(q c.Request, blocks [][]byte) bool {
	return s.Prepare(q) && q.Digest == sha256.Sum256(s.record()) && (s.x.self == 1 && s.phase == c.Settled || s.x.self == 2 && s.phase == c.Active && s.Validate(q.Transfer, blocks))
}

type cutDevice struct{ s *cutCase }

func (d cutDevice) Recover(_ c.Ref) error { return d.s.x.disk.Sync() }
func (d cutDevice) Flush(_ c.Ref) error   { return d.s.x.disk.Sync() }
func (d cutDevice) Ready(q c.Request, p c.Peer) bool {
	return p == d.s.x.peers[2] && q.Decision == c.Commit && d.s.Prepare(q) && q.Digest == sha256.Sum256(d.s.record())
}

func (s *cutCase) handle(p c.Peer, q c.Request) ([]byte, error) {
	x := s.x
	var result []byte
	var e error
	switch x.self {
	case 1:
		if p != x.peers[2] || q.Method != 24 || q.Object != s.root {
			return nil, c.ErrDenied
		}
		if s.phase != c.Settled {
			return nil, c.ErrAgain
		}
		s.arm(7)
		result, e = s.owner.Handle(p, q)
	case 2:
		if p != x.peers[1] || q.Object != s.root {
			return nil, c.ErrDenied
		}
		switch q.Method {
		case 7, 20, 21:
		case 22:
			s.arm(0)
		case 23:
			s.arm(3)
		default:
			return nil, c.ErrDenied
		}
		result, e = s.owner.Handle(p, q)
		if e == nil && q.Method == 23 && !s.launched {
			if s.owner.Serving(8) {
				return nil, c.ErrInvalid
			}
			s.launched = true
			x.target <- s.i
		}
	case 3:
		if q.Object != s.vol && q.Method != 23 {
			return nil, c.ErrDenied
		}
		switch q.Method {
		case 30:
			if p != x.peers[1] {
				return nil, c.ErrDenied
			}
			old := s.initial()
			if ticket, err := s.volume.Begin(old); err == nil {
				first, e := s.volume.Handle(p, q)
				if e != nil {
					return nil, e
				}
				st, e := c.ParseState(first)
				if e != nil || st.Phase != c.Draining || st.Progress != 1 {
					return nil, c.ErrInvalid
				}
				if e = s.mutate(s.record()); e != nil {
					return nil, e
				}
				if e = s.volume.Finish(ticket); e != nil {
					return nil, e
				}
			}
			s.arm(1)
		case 23:
			if p != x.peers[1] || !s.Prepare(q) {
				return nil, c.ErrDenied
			}
			s.arm(4)
		case 31:
			if p != x.peers[2] {
				return nil, c.ErrDenied
			}
			s.arm(5)
		case 7:
		default:
			return nil, c.ErrDenied
		}
		result, e = s.volume.Handle(p, q)
		if e == nil {
			if _, old := s.volume.Begin(s.initial()); old == nil {
				return nil, c.ErrInvalid
			}
			if q.Method == 31 {
				current, e := s.volume.Current()
				if e != nil {
					return nil, e
				}
				if current.Generation != 42 || current.Writer != p || current.MountGen != 8 {
					return nil, c.ErrInvalid
				}
				ticket, e := s.volume.Begin(current)
				if e != nil {
					return nil, e
				}
				data := s.recordWithWriter()
				if e = s.mutate(data); e != nil {
					return nil, e
				}
				if e = s.volume.Finish(ticket); e != nil {
					return nil, e
				}
			}
		}
	}
	return result, s.restart(e)
}
func (s *cutCase) mutate(data []byte) error {
	off := int64(31<<20) + int64(s.i*512)
	if n, e := s.x.disk.WriteAt(data, off); e != nil || n != len(data) {
		return c.ErrDisk
	}
	if e := s.x.disk.Sync(); e != nil {
		return e
	}
	check := make([]byte, len(data))
	if n, e := s.x.disk.ReadAt(check, off); e != nil || n != len(data) || !bytes.Equal(data, check) {
		return c.ErrDisk
	}
	return nil
}
func (s *cutCase) source(ctx context.Context) error {
	x := s.x
	a, b := x.peers[1], x.peers[2]
	prepare := c.Request{Method: 20, Op: s.op, Object: s.root, Expected: 7, Transfer: c.Transfer{From: a, To: b, NewGen: 8, Schema: "glenda.test.Cuts@1.0.0", External: []c.Ref{s.vol}}}
	if e := s.owner.Start(prepare); e != nil {
		return e
	}
	if _, e := x.call(ctx, 2, prepare); e != nil {
		return e
	}
	link := x.n.Association(2)
	if link == nil {
		return portal.ErrClosed
	}
	data := s.record()
	token, e := link.Copy(ctx, cutFrame(s.op), s.transfer(), data)
	if e != nil {
		return e
	}
	if _, e = x.call(ctx, 2, c.Request{Method: 21, Op: s.op, Object: s.root, Expected: 7, Bytes: uint64(len(data)), Data: c.Token(token)}); e != nil {
		return e
	}
	if e = link.Release(ctx, cutFrame(s.op), portal.BusinessLane, token); e != nil {
		return e
	}
	if e = s.owner.Stop(s.op); e != nil {
		return e
	}
	if s.owner.Serving(7) {
		return c.ErrInvalid
	}
	final := c.Request{Method: 22, Op: s.op, Object: s.root, Expected: 7, Count: 1, Total: uint64(len(data)), Digest: sha256.Sum256(data)}
	state, e := x.call(ctx, 2, final)
	if e != nil {
		return e
	}
	if e = s.owner.TargetPrepared(b, final, state); e != nil {
		return e
	}
	seal := c.Request{Method: 30, Op: s.op, Object: s.vol, Expected: 40, Mount: s.root, MountGen: 7, Next: b}
	state, e = x.call(ctx, 3, seal)
	if e == errHeld {
		return e
	}
	if e != nil || state.Phase != c.NoWriter || state.Generation != 41 {
		return fmt.Errorf("seal %v %v", state, e)
	}
	s.phase = c.Draining
	s.arm(2)
	decision, e := s.owner.Decide(s.op, c.Commit)
	if e = s.restart(e); e == c.ErrAgain {
		decision, e = s.owner.Decide(s.op, c.Commit)
	}
	if e != nil {
		return e
	}
	if _, e = s.owner.Decide(s.op, c.Abort); e == nil || s.owner.Serving(7) {
		return c.ErrInvalid
	}
	if _, e = x.call(ctx, 3, decision); e != nil {
		return e
	}
	if _, e = x.call(ctx, 2, decision); e != nil {
		return e
	}
	if x.hold && s.i/2 != 7 {
		// B now drives the grant and activation. These cases deliberately
		// never reach the terminal state that the ordinary source waits for.
		return nil
	}
	for {
		state, e = x.call(ctx, 3, c.Request{Method: 7, Object: s.vol, Op: s.op, Expected: 40, Family: c.Storage})
		if e != nil {
			return e
		}
		if state.Phase == c.Active && state.Generation == 42 && state.Peer == b {
			state, e = x.call(ctx, 2, c.Request{Method: 7, Object: s.root, Op: s.op, Expected: 7, Family: c.Ownership})
			if e != nil {
				return e
			}
			if state.Phase == c.Active && state.Generation == 8 && state.Peer == b {
				break
			}
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(25 * time.Millisecond):
		}
	}
	state, e = x.call(ctx, 3, seal)
	if e != nil || state.Generation != 42 || state.Peer != b {
		return fmt.Errorf("stale seal %v %v", state, e)
	}
	x.mu.Lock()
	s.phase = c.Settled
	x.mu.Unlock()
	if x.hold {
		// A still receives 24 on its control lane. The final barrier waits
		// for B to observe UNKNOWN and for A's disk to be sealed.
		return nil
	}
	for {
		x.mu.Lock()
		out, e := s.owner.Handle(a, c.Request{Method: 7, Op: s.op, Expected: 7, Object: s.root, Family: c.Ownership})
		x.mu.Unlock()
		if e != nil {
			return e
		}
		state, e = c.ParseState(out)
		if e != nil {
			return e
		}
		if state.Phase == c.Settled {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(20 * time.Millisecond):
		}
	}
}
func (s *cutCase) target(ctx context.Context) error {
	x := s.x
	grant := c.Request{Method: 31, Object: s.vol, Op: s.op, Expected: 41, Mount: s.root, MountGen: 8}
	state, e := x.call(ctx, 3, grant)
	if e == errHeld {
		return e
	}
	if e != nil || state.Phase != c.Active || state.Generation != 42 || state.Peer != x.peers[2] {
		return fmt.Errorf("grant %v %v", state, e)
	}
	x.mu.Lock()
	s.phase = c.Active
	s.arm(6)
	_, e = s.owner.Activate(s.op)
	if e = s.restart(e); e == c.ErrAgain {
		_, e = s.owner.Activate(s.op)
	}
	running := s.owner.Serving(8)
	x.mu.Unlock()
	if e == errHeld {
		return e
	}
	if e != nil || !running {
		return fmt.Errorf("activate %t %v", running, e)
	}
	receipt := c.Request{Method: 24, Op: s.op, Object: s.root, Expected: 7, NewGen: 8, Digest: sha256.Sum256(s.record())}
	for range 2 {
		state, e = x.call(ctx, 1, receipt)
		if e == errHeld {
			return e
		}
		if e != nil || state.Phase != c.Settled {
			return fmt.Errorf("receipt %v %v", state, e)
		}
	}
	return nil
}
func (x *controlCuts) runCases(ctx context.Context) error {
	if x.self == 1 {
		for i, s := range x.cases {
			if e := x.n.WaitFresh(ctx); e != nil {
				return e
			}
			err := s.source(ctx)
			if x.hold && i/2 < 5 {
				if err != errHeld {
					return fmt.Errorf("source cut %d missing: %v", i, err)
				}
			} else if err != nil {
				return fmt.Errorf("case %d: %w", i, err)
			}
		}
		if !x.hold {
			logf("GLENDA:CUTS handoff id=1 points=8 reopen=16 writer=42 stale=denied duplicate24=stable")
		}
	} else if x.self == 2 {
		n := cutCases
		if x.hold {
			n = 6 // two cases each at grant, activation and receipt
		}
		for range n {
			select {
			case <-ctx.Done():
				return ctx.Err()
			case i := <-x.target:
				e := x.cases[i].target(ctx)
				if x.hold && e != errHeld {
					return fmt.Errorf("target cut %d missing: %v", i, e)
				}
				if !x.hold && e != nil {
					return fmt.Errorf("target case %d: %w", i, e)
				}
			}
		}
	}
	return nil
}
func (x *controlCuts) audit() error {
	x.mu.Lock()
	defer x.mu.Unlock()
	// No diagnostic success before all peer work is complete. Verify what
	// actually survived, independently of the actor's last reported status.
	if x.self == 3 {
		if x.provider.Available()[0] != 1 || !x.resume && !x.drained {
			return c.ErrInvalid
		}
	} else if x.domain.Available()[0] != [3]uint64{0, 24, 40}[x.self] {
		return c.ErrInvalid
	}
	if x.hold || x.resume {
		if e := x.auditInterruptedBudget(); e != nil {
			return e
		}
	}
	if x.resume {
		return nil // all 16 recovered records were checked in recover
	}
	for i, s := range x.cases {
		expected := [8]uint64{2, 3, 1, 2, 3, 3, 2, 1}[i/2]
		if s.injected != (expected == x.self) {
			return fmt.Errorf("case %d injected=%t node=%d", i, s.injected, x.self)
		}
		if x.hold {
			if s.journal.fired != s.injected || s.journal.armed {
				return fmt.Errorf("case %d unexpected journal status", i)
			}
			continue
		}
		if x.self == 3 {
			cur, e := s.volume.Current()
			if e != nil || cur.Generation != 42 || cur.Writer != x.peers[2] || cur.Op != s.op {
				return c.ErrInvalid
			}
			if err := s.checkDisk(s.recordWithWriter()); err != nil {
				return err
			}
			continue
		}
		state, e := s.owner.Inspect(s.op)
		if e != nil {
			return e
		}
		if x.self == 1 {
			if state.Phase != c.Settled || state.Peer != x.initial[2] || state.Generation != 8 || s.owner.Serving(7) {
				return c.ErrInvalid
			}
		} else if state.Phase != c.Active || state.Generation != 8 || !s.owner.Serving(8) {
			return c.ErrInvalid
		}
	}
	return nil
}
