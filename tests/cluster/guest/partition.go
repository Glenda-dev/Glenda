//go:build glenda

package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"fmt"
	"sync"
	"time"

	"glenda/services/management/control"
	"glenda/services/management/system/cluster"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

// Exercise one pre-authorized test Port per directed edge of a three-node
// ring. The receiver blocks all wait_capacity calls until the accepted
// completion arrives. It never holds a Portal lock while waiting.
const probeSpace uint64 = 0x5400000000000000
const probeDepth = 16

type partitionProbe struct {
	self                        uint64
	profile                     uint8
	n                           *node.Node
	mu                          sync.Mutex
	link                        *portal.Association
	held, drained               uint32
	revoked, canceled, complete bool
	release                     chan struct{}
}

func (p *partitionProbe) attach(n *node.Node) { p.mu.Lock(); p.n = n; p.mu.Unlock() }
func probeBinding(from, to uint64) []byte {
	b, err := (portal.Binding{Actor: portal.ID{Issuer: from, Serial: 1}, Partition: portal.ID{Issuer: from, Serial: 2}, Branch: portal.ID{Issuer: from, Serial: 3}, BranchGen: 1, Object: portal.Ref{ID: portal.ID{Issuer: to, Serial: probeSpace}}, OwnerGen: 1, Protocol: "glenda.event.Port@1.0.0", Methods: []uint32{4, 10}}).MarshalBinary()
	if err != nil {
		panic(err)
	}
	return b
}
func probeFrame(boot uint64, kind uint16, index uint64) portal.Frame {
	f := portal.Frame{Kind: kind, Op: portal.Op{Epoch: boot, Serial: probeSpace + index}, Internal: true, Remaining: portal.Unlimited}
	if kind == portal.Bind {
		return f
	}
	f.SID = probeSpace + 1
	f.Method = 4
	if index == 32 {
		f.Method = 10
	}
	if kind == portal.Invoke {
		values := binary.LittleEndian.AppendUint64(nil, portal.Unlimited)
		if index == 32 {
			values = make([]byte, 48)
			binary.LittleEndian.PutUint64(values, boot)
			binary.LittleEndian.PutUint64(values[8:], probeSpace+1)
			binary.LittleEndian.PutUint16(values[24:], 1)
		}
		f.Body, _ = (portal.Call{Values: values}).MarshalBinary()
	}
	return f
}
func configurePartition(cfg *node.Config) *partitionProbe {
	p := &partitionProbe{self: cfg.Self, profile: cfg.Profile, release: make(chan struct{})}
	cfg.Business.Credits = portal.Credits{Normal: probeDepth, Progress: 8, Member: 4}
	cfg.Business.Classify = func(_ portal.Peer, lane uint8, f portal.Frame) portal.Class {
		if f.Op.Serial>>56 != probeSpace>>56 {
			return portal.Deny
		}
		if lane == portal.BusinessLane && f.Kind == portal.Invoke && f.Method == 4 {
			return portal.New
		}
		if lane == portal.ControlLane {
			switch f.Kind {
			case portal.Bind:
				return portal.New
			case portal.Check, portal.Cancel:
				return portal.Progress
			case portal.Invoke:
				if f.Method == 10 {
					return portal.Progress
				}
			case portal.Control:
				if f.Method == 5 || f.Method == 7 {
					return portal.Progress
				}
			}
		}
		return portal.Deny
	}
	cfg.Business.Handle = p.handle
	cfg.Business.Command = p.command
	return p
}
func (p *partitionProbe) handle(ctx context.Context, peer portal.Peer, _ uint8, f portal.Frame) ([]byte, int32) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.n == nil || peer.Node%3+1 != p.self || peer.Boot == 0 || peer.Boot != f.Op.Epoch || !f.Internal {
		return nil, -5
	}
	link := p.n.Association(peer.Node)
	if link == nil || link.Peer() != peer {
		return nil, portal.NoBinding
	}
	if f.Kind == portal.Bind {
		if p.link != nil || p.revoked || !bytes.Equal(f.Body, probeBinding(peer.Node, p.self)) {
			return nil, -5
		}
		p.link = link
		return binary.LittleEndian.AppendUint64(nil, probeSpace+1), 0
	}
	if link != p.link || f.SID != probeSpace+1 {
		return nil, portal.NoBinding
	}
	index := f.Op.Serial - probeSpace
	expect := probeFrame(peer.Boot, f.Kind, index)
	if f.Method != expect.Method || !bytes.Equal(f.Body, expect.Body) {
		return nil, -7
	}
	result, _ := (portal.Result{}).MarshalBinary()
	switch f.Kind {
	case portal.Invoke:
		if index == 32 {
			if !p.canceled || !p.revoked || p.held != 1<<probeDepth-1 {
				return nil, -5
			}
			if !p.complete {
				p.complete = true
				close(p.release)
			}
			return result, 0
		}
		if index < 1 || index > probeDepth || p.revoked {
			return nil, -5
		}
		bit := uint32(1) << (index - 1)
		if p.held&bit != 0 {
			return nil, portal.Conflict
		}
		p.held |= bit
		p.mu.Unlock()
		select {
		case <-p.release:
		case <-ctx.Done():
		case <-link.Done():
		}
		p.mu.Lock()
		if !p.complete {
			return nil, -11
		}
		p.drained++
		if index == 1 && p.canceled {
			result, _ = (portal.Result{Business: -6}).MarshalBinary()
		}
		return result, 0
	case portal.Cancel, portal.Check:
		if index < 1 || index > probeDepth || p.held&(1<<(index-1)) == 0 {
			return nil, -20
		}
		if f.Kind == portal.Cancel {
			if index != 1 {
				return nil, -5
			}
			p.canceled = true
			return nil, 0
		}
		if !p.complete {
			return nil, portal.InProgress
		}
		if index == 1 && p.canceled {
			result, _ = (portal.Result{Business: -6}).MarshalBinary()
		}
		return result, 0
	}
	return nil, -7
}
func probeRequest(from, to, boot, serial uint64, method uint32) control.Request {
	q := control.Request{Method: method, Op: control.Op{Epoch: boot, Serial: probeSpace + serial}, Object: control.Ref{ID: control.ID{Issuer: to, Serial: probeSpace}}, Expected: 1, Family: control.Branch}
	if method == 5 {
		q.Branch = control.ID{Issuer: from, Serial: 3}
		q.BranchGen = 1
	}
	return q
}
func (p *partitionProbe) command(_ context.Context, peer portal.Peer, _ uint8, f portal.Frame) ([]byte, int32) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.n == nil || peer.Node%3+1 != p.self || peer.Boot != f.Op.Epoch || p.link == nil || p.n.Association(peer.Node) != p.link {
		return nil, -5
	}
	if f.Op.Serial != probeSpace+64 || f.Method == 7 && !p.revoked {
		return nil, -20
	}
	q := probeRequest(peer.Node, p.self, peer.Boot, 64, f.Method)
	b, err := q.MarshalBinary()
	if err != nil || !bytes.Equal(b, f.Body) {
		return nil, -7
	}
	s := control.State{Phase: control.Active, Generation: 1, Peer: control.Peer(peer), Progress: uint64(probeDepth - p.drained)}
	if f.Method == 5 {
		p.revoked = true
	}
	if p.revoked {
		s.Phase = control.Draining
		s.Reason = control.Participants
	}
	if p.complete && p.drained == probeDepth {
		s.Phase = control.Settled
		s.Reason = control.Clear
	}
	return s.Bytes(), 0
}

func probeMember(ctx context.Context, n *node.Node, a *portal.Association) error {
	v := n.View()
	r, e := a.Command(ctx, portal.Frame{Kind: portal.MemberMessage, Method: 4, Body: binary.LittleEndian.AppendUint64(nil, v.Version), Remaining: portal.Unlimited})
	if e != nil {
		return e
	}
	other, e := cluster.ParseView(r.Body)
	if e != nil || r.Status != 0 || v.Version != other.Version || v.Config != other.Config || v.Cluster != other.Cluster {
		return fmt.Errorf("partition view %d: %v", r.Status, e)
	}
	return nil
}
func (p *partitionProbe) saturate(ctx context.Context, boot uint64, a *portal.Association) error {
	to := a.Peer().Node
	bind := probeFrame(boot, portal.Bind, 30)
	bind.Body = probeBinding(p.self, to)
	r, err := a.Call(ctx, portal.ControlLane, bind)
	if err != nil || r.Status != 0 || len(r.Body) != 8 || binary.LittleEndian.Uint64(r.Body) != probeSpace+1 {
		return fmt.Errorf("probe bind %d: %v", r.Status, err)
	}
	done := make(chan error, probeDepth)
	for i := uint64(1); i <= probeDepth; i++ {
		go func() {
			r, e := a.Call(ctx, portal.BusinessLane, probeFrame(boot, portal.Invoke, i))
			var result portal.Result
			if i == 1 {
				result.Business = -6
			}
			b, _ := result.MarshalBinary()
			if e != nil || r.Status != 0 || !bytes.Equal(b, r.Body) {
				e = fmt.Errorf("probe data %d status=%d: %v", i, r.Status, e)
			}
			done <- e
		}()
	}
	command := func(method uint32) (control.State, error) {
		b, e := p.n.Control(ctx, to, probeRequest(p.self, to, boot, 64, method))
		if e != nil {
			return control.State{}, e
		}
		return control.ParseState(b)
	}
	// CHECK proves all 16 operations have actually reached the receiver.
	for i := uint64(1); i <= probeDepth; {
		r, e := a.Call(ctx, portal.ControlLane, probeFrame(boot, portal.Check, i))
		if e != nil || r.Status != -20 && r.Status != portal.InProgress {
			return fmt.Errorf("check %d: status=%d %v", i, r.Status, e)
		}
		if r.Status == portal.InProgress {
			i++
			continue
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case e := <-done:
			return fmt.Errorf("early probe answer: %v", e)
		case <-time.After(20 * time.Millisecond):
		}
	}
	if _, e := a.Call(ctx, portal.BusinessLane, probeFrame(boot, portal.Invoke, 17)); e != portal.ErrCredit {
		return fmt.Errorf("extra credit: %v", e)
	}
	if e := probeMember(ctx, p.n, a); e != nil {
		return e
	}
	if s, e := command(5); e != nil || s.Phase != control.Draining || s.Progress != probeDepth {
		return fmt.Errorf("revoke phase %d: %v", s.Phase, e)
	}
	for _, step := range []struct {
		kind   uint16
		index  uint64
		status int32
	}{{portal.Check, 1, portal.InProgress}, {portal.Cancel, 1, 0}, {portal.Invoke, 32, 0}, {portal.Check, 1, 0}} {
		r, e := a.Call(ctx, portal.ControlLane, probeFrame(boot, step.kind, step.index))
		if e != nil || r.Status != step.status {
			return fmt.Errorf("progress %d status=%d: %v", step.kind, r.Status, e)
		}
		if step.kind == portal.Check && r.Status == 0 {
			b, _ := (portal.Result{Business: -6}).MarshalBinary()
			if !bytes.Equal(b, r.Body) {
				return fmt.Errorf("canceled receipt changed")
			}
		}
	}
	for range probeDepth {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case e := <-done:
			if e != nil {
				return e
			}
		}
	}
	if s, e := command(7); e != nil || s.Phase != control.Settled {
		return fmt.Errorf("probe settled phase %d: %v", s.Phase, e)
	}
	logf("GLENDA:PARTITION saturated id=%d depth=%d member=1 revoke=1 cancel=1 complete=1 query=1", p.self, probeDepth)
	return nil
}

func (p *partitionProbe) watch(ctx context.Context, a *portal.Association) error {
	peer := a.Peer().Node
	lastProgress := time.Now()
	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-a.Done():
		case <-time.After(200 * time.Millisecond):
		}
		check, cancel := context.WithTimeout(ctx, 1200*time.Millisecond)
		done := make(chan error, 1)
		go func() { done <- probeMember(check, p.n, a) }()
		var err error
		select {
		case err = <-done:
		case <-check.Done():
			err = check.Err()
		case <-a.Done():
			err = portal.ErrClosed
		}
		cancel()
		if err == nil {
			lastProgress = time.Now()
			continue
		}
		if err == portal.ErrCredit && time.Since(lastProgress) < 2*time.Second {
			continue
		}
		if ctx.Err() != nil {
			return ctx.Err()
		}
		logf("GLENDA:LINK stalled node=%d peer=%d profile=%d error=%v", p.self, peer, p.profile, err)
		// Link failure cannot invalidate an otherwise fresh majority read.
		// Probe the remaining interval independently of physical connectivity.
		if p.profile == 0 && peer == p.self%3+1 && p.n.Eligible(a.Peer()) {
			if e := p.admission(a.Peer(), 4, true); e != nil && p.n.Eligible(a.Peer()) {
				return e
			}
		}
		a.Close()
		logf("GLENDA:LINK closed node=%d peer=%d profile=%d", p.self, peer, p.profile)
		return nil
	}
}
func (p *partitionProbe) run(ctx context.Context) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	n := p.n
	st := n.Status()
	to := p.self%3 + 1
	a := n.Association(to)
	if a == nil {
		return portal.ErrClosed
	}
	if e := p.saturate(ctx, st.Boot, a); e != nil {
		return e
	}
	if e := n.WaitFresh(ctx); e != nil {
		return e
	}
	if e := p.admission(a.Peer(), 1, true); e != nil {
		return e
	}
	var links [4]*portal.Association
	var recovery [4]uint64
	closed := make(chan error, 2)
	for id := uint64(1); id <= 3; id++ {
		if id == p.self {
			continue
		}
		links[id] = n.Association(id)
		recovery[id] = n.Recoveries(id)
		if links[id] == nil || !n.Eligible(links[id].Peer()) {
			return portal.ErrDenied
		}
		go func() { closed <- p.watch(ctx, links[id]) }()
	}
	logf("GLENDA:PARTITION armed id=%d profile=%d boot=%d", p.self, p.profile, st.Boot)
	for range 2 {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case e := <-closed:
			if e != nil {
				return e
			}
		}
	}
	wait := func(ok func() bool) error {
		for !ok() {
			if e := n.Status().Err; e != nil {
				return e
			}
			select {
			case <-ctx.Done():
				return ctx.Err()
			case <-time.After(40 * time.Millisecond):
			}
		}
		return nil
	}
	if p.profile == 0 {
		if e := wait(func() bool { return !n.Status().Valid }); e != nil {
			return e
		}
		for _, old := range links {
			if old != nil && n.Eligible(old.Peer()) {
				return fmt.Errorf("expired admission")
			}
		}
		if e := p.admission(a.Peer(), 2, false); e != nil {
			return e
		}
		logf("GLENDA:PARTITION expired id=%d profile=0 boot=%d eligible=0", p.self, st.Boot)
	} else {
		if e := wait(func() bool {
			for id, old := range links {
				if old != nil && n.Recoveries(uint64(id)) <= recovery[id] {
					return false
				}
			}
			return true
		}); e != nil {
			return e
		}
		logf("GLENDA:PARTITION rc-lost id=%d profile=1 boot=%d tls=2", p.self, st.Boot)
	}
	if e := wait(func() bool {
		s := n.Status()
		if s.Normal != 2 || !s.Valid {
			return false
		}
		for id, old := range links {
			if old != nil {
				a := n.Association(uint64(id))
				if a == nil || a == old || a.Peer() != old.Peer() || n.Recoveries(uint64(id)) <= recovery[id] {
					return false
				}
			}
		}
		return true
	}); e != nil {
		return e
	}
	if e := n.WaitFresh(ctx); e != nil {
		return e
	}
	for id, old := range links {
		if old == nil {
			continue
		}
		a := n.Association(uint64(id))
		if a == nil || a == old || !n.Eligible(old.Peer()) || a.Peer() != old.Peer() {
			return portal.ErrDenied
		}
		if e := probeMember(ctx, n, a); e != nil {
			return e
		}
		if uint64(id) == to {
			r, e := a.Call(ctx, portal.ControlLane, probeFrame(st.Boot, portal.Check, 1))
			if e != nil || r.Status != portal.NoBinding {
				return fmt.Errorf("old sid %d: %v", r.Status, e)
			}
		}
		logf("GLENDA:LINK rejoined node=%d peer=%d profile=%d", p.self, id, p.profile)
	}
	if e := p.admission(a.Peer(), 3, true); e != nil {
		return e
	}
	logf("GLENDA:PARTITION recovered id=%d profile=%d boot=%d old_sid=denied", p.self, p.profile, st.Boot)
	return nil
}

// These scratch objects have no live credentials or devices. They only
// exercise admission to the two preparations. No phase can activate them
// and this in-memory journal is not evidence of recovery after a restart.
type probeJournal []byte

func (j *probeJournal) Load() ([]byte, error) { return bytes.Clone(*j), nil }
func (j *probeJournal) Save(b []byte) error   { *j = bytes.Clone(b); return nil }

type probePolicy struct{ self, target control.Peer }

func (x probePolicy) Register(manager control.Peer, q control.Request) ([]control.Path, error) {
	if manager != x.self || q.Receiver != x.target || q.Point != x.target || q.Bind.Protocol != "glenda.event.Port@1.0.0" || len(q.Bind.Methods) != 1 || q.Bind.Methods[0] != 4 {
		return nil, control.ErrDenied
	}
	return []control.Path{{Holder: q.Receiver, Range: q.Object, AccessGen: q.Bind.BranchGen, Path: control.Pending}}, nil
}
func (probePolicy) Prepared(control.Peer, control.Request) bool { return false }
func (probePolicy) Bound(control.Request) bool                  { return false }
func (probePolicy) Verify(control.Peer, control.Request) bool   { return false }
func (x probePolicy) Prepare(q control.Request) bool {
	return q.Transfer.From == x.self && q.Transfer.To == x.target && q.Transfer.Schema == "glenda.test.Probe@1.0.0"
}
func (probePolicy) Block(control.Peer, control.Request) ([]byte, error) {
	return nil, control.ErrDenied
}
func (probePolicy) Validate(control.Transfer, [][]byte) bool           { return false }
func (probePolicy) Quiesce(control.Ref, uint64) error                  { return control.ErrDenied }
func (probePolicy) External(control.Request, control.Ref, uint32) bool { return false }
func (probePolicy) Ready(control.Request, [][]byte) bool               { return false }

func (p *partitionProbe) admission(peer portal.Peer, stage uint64, expected bool) error {
	self := control.Peer{Node: p.self, Boot: p.n.Status().Boot}
	target := control.Peer(peer)
	policy := probePolicy{self, target}
	id := func(offset uint64) control.ID {
		return control.ID{Issuer: self.Boot, Serial: probeSpace + stage*256 + offset}
	}
	root := control.Ref{ID: id(1)}
	local := control.Local{
		Cluster: p.n.View().Cluster, Self: self, Disk: new(probeJournal), Fresh: true,
		Authorize: func(a control.Peer, q control.Request) bool { return a == self && q.Expected == 1 },
		Admit:     func(_ control.Peer, _ control.Request) bool { return p.n.Eligible(peer) },
	}
	r, err := control.OpenResource(local, root, 1, policy)
	if err != nil {
		return err
	}
	local.Disk = new(probeJournal)
	owner, err := control.OpenOwner(local, control.Ref{ID: id(2)}, self, 1, policy)
	if err != nil {
		return err
	}
	dial := p.n.Eligible(peer)
	_, grant := r.Handle(self, control.Request{Method: 3, Op: control.Op{Epoch: self.Boot, Serial: id(3).Serial}, Object: root, Expected: 1, Receiver: target, Point: target, Bind: control.Binding{Actor: id(4), Partition: id(5), Branch: id(6), BranchGen: 1, Object: root, OwnerGen: 1, Protocol: "glenda.event.Port@1.0.0", Methods: []uint32{4}}})
	move := owner.Start(control.Request{Method: 20, Op: control.Op{Epoch: self.Boot, Serial: id(7).Serial}, Object: control.Ref{ID: id(2)}, Expected: 1, Transfer: control.Transfer{From: self, To: target, NewGen: 2, Schema: "glenda.test.Probe@1.0.0"}})
	var want error
	if !expected {
		want = control.ErrDenied
	}
	if dial != expected || grant != want || move != want {
		return fmt.Errorf("admission stage=%d dial=%t grant=%v transfer=%v", stage, dial, grant, move)
	}
	logf("GLENDA:PARTITION admission id=%d stage=%d eligible=%t grant=%t transfer=%t", p.self, stage, dial, grant == nil, move == nil)
	return nil
}
