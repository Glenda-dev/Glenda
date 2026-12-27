//go:build glenda

package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"fmt"
	"runtime"
	"sync"

	"glenda/runtime/gonative/platform"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

// A single A->B test binding. Only the Linux supervisor on A can create a
// continuation. The native PID 1 transport never accepts a host CPU frame.
const linuxSID uint64 = 0x5500_0000_0000_0001
const linuxBytes = 1408

type personaProgram struct {
	trial                *waitTrial
	web, blocked         bool
	owner, executor      uint64
	hold                 bool
	mu                   sync.Mutex
	n                    *node.Node
	id                   uint64
	ready                chan struct{}
	done                 chan error
	link                 *portal.Association
	serial               uint64
	busy, closed, exited bool
}

func (p *personaProgram) attach(n *node.Node) { p.mu.Lock(); p.n = n; p.mu.Unlock() }
func (p *personaProgram) linuxBinding() []byte {
	b, err := (portal.Binding{Actor: portal.ID{Issuer: p.owner, Serial: 1}, Partition: portal.ID{Issuer: p.owner, Serial: 2}, Branch: portal.ID{Issuer: p.owner, Serial: 3}, BranchGen: 1, Object: portal.Ref{ID: portal.ID{Issuer: p.executor, Serial: linuxSID}}, OwnerGen: 1, Protocol: "glenda.linux.Execution@1.0.0", Methods: []uint32{1, 2}}).MarshalBinary()
	if err != nil {
		panic(err)
	}
	return b
}
func (p *personaProgram) linuxPart(k uint16) portal.Transfer {
	return portal.Transfer{Purpose: k, Index: uint32(k - 1), Mode: 1, Bytes: linuxBytes, Context: portal.ID{Issuer: p.executor, Serial: linuxSID}}
}
func configurePersona(cfg *node.Config, spec deployment) (*personaProgram, error) {

	p := &personaProgram{owner: 1, executor: 2, web: spec.Workload == "linux-nginx", hold: spec.HoldPersona, id: spec.Self, ready: make(chan struct{}), done: make(chan error, 1)}
	base := cfg.Business
	reverse := spec.Workload == "linux-keeper-worker"
	if reverse {
		p.owner, p.executor = 2, 1
		p.web = spec.Web != 0
		p.blocked = spec.Web >= 2
		if spec.Web >= 3 {
			p.trial = &waitTrial{}
		}
	}
	cfg.Business.Classify = func(peer portal.Peer, lane uint8, f portal.Frame) portal.Class {
		if reverse && f.Op.Serial>>56 != linuxSID>>56 {
			return base.Classify(peer, lane, f)
		}
		if f.Op.Serial>>56 != linuxSID>>56 || peer.Node+p.id != 3 || !f.Internal {
			return portal.Deny
		}
		if lane == portal.ControlLane && f.Kind == portal.Bind && f.SID == 0 {
			return portal.New
		}
		if f.SID == linuxSID && lane == portal.BusinessLane {
			if f.Kind == portal.Bulk {
				return portal.Progress
			}
			if f.Kind == portal.Invoke {
				return portal.New
			}
		}
		return portal.Deny
	}
	cfg.Business.Authorize = func(peer portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if reverse && f.Op.Serial>>56 != linuxSID>>56 {
			return base.Authorize(peer, f, t)
		}
		p.mu.Lock()
		defer p.mu.Unlock()
		if p.closed || p.link == nil || p.link.Peer() != peer || p.n.Association(peer.Node) != p.link || !p.n.Eligible(peer) || f.SID != linuxSID || !f.Internal {
			return false
		}
		if p.id == p.executor {
			return !p.busy && f.Op.Epoch == peer.Boot && f.Op.Serial == p.serial+1 && t == p.linuxPart(1)
		}
		return p.busy && f.Op.Epoch == p.n.Status().Boot && f.Op.Serial == p.serial && t == p.linuxPart(2)
	}
	cfg.Business.Handle = func(ctx context.Context, peer portal.Peer, lane uint8, f portal.Frame) ([]byte, int32) {
		if reverse && f.Op.Serial>>56 != linuxSID>>56 {
			return base.Handle(ctx, peer, lane, f)
		}
		return p.handle(ctx, peer, lane, f)
	}
	return p, nil
}
func (p *personaProgram) handle(ctx context.Context, peer portal.Peer, _ uint8, f portal.Frame) ([]byte, int32) {
	if p.id != p.executor || peer.Node != p.owner || peer.Boot == 0 || f.Op.Epoch != peer.Boot || !f.Internal {
		return nil, -5
	}
	if f.Kind == portal.Bind {
		select {
		case <-p.ready:
		case <-ctx.Done():
			return nil, -5
		}
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed || p.busy || p.n == nil || !p.n.Eligible(peer) {
		return nil, -5
	}
	a := p.n.Association(p.owner)
	if a == nil || a.Peer() != peer {
		return nil, portal.NoBinding
	}
	if f.Kind == portal.Bind {
		if p.link != nil || f.Op.Serial != linuxSID || !bytes.Equal(f.Body, p.linuxBinding()) {
			return nil, -5
		}
		p.link = a
		p.serial = linuxSID
		return binary.LittleEndian.AppendUint64(nil, linuxSID), 0
	}
	if a != p.link || f.SID != linuxSID || f.Op.Serial != p.serial+1 || f.Kind != portal.Invoke {
		return nil, portal.NoBinding
	}
	c, err := portal.ParseCall(f.Body)
	if err != nil || len(c.Values)+len(c.Selectors) != 0 {
		return nil, -5
	}
	if f.Method == 2 && len(c.Parts) == 0 && p.exited {
		p.closed = true
		err = platform.LinuxStop()
		p.done <- err
		if err != nil {
			return nil, -5
		}
		result, _ := (portal.Result{}).MarshalBinary()
		return result, 0
	}
	if p.exited || f.Method != 1 || len(c.Parts) != 2 || c.Parts[0].Kind != 1 || c.Parts[0].Bytes != linuxBytes || c.Parts[1].Kind != 2 || c.Parts[1].Bytes != linuxBytes {
		return nil, -5
	}
	t := c.Parts[0].Token
	buf, err := a.Take(t, f, p.linuxPart(1))
	if err != nil {
		return nil, -5
	}
	var frame platform.LinuxContext
	copy(frame[:], buf)
	if a.Finish(t) != nil || !p.web && binary.LittleEndian.Uint64(frame[:]) != f.Op.Serial-linuxSID {
		return nil, -5
	}
	p.busy = true
	p.serial++
	p.mu.Unlock()
	parked := p.blocked && binary.LittleEndian.Uint64(frame[:]) == ^uint64(0)
	body, err := p.execute(ctx, a, f, &frame)
	p.mu.Lock()
	p.busy = false
	if p.owner == 2 {
		p.exited = parked || p.keeperReturn(&frame)
	} else {
		p.exited = binary.LittleEndian.Uint64(frame[:]) != 0 && linuxExit(&frame)
	}
	if err != nil {
		p.closed = true
		p.done <- err
		return nil, -5
	}
	return body, 0
}

func (p *personaProgram) execute(ctx context.Context, a *portal.Association, f portal.Frame, pkt *platform.LinuxContext) ([]byte, error) {
	if p.trial != nil {
		r := waitRequestOf(pkt)
		if r.Kind == waitSubmit || r.Kind == waitQuery || r.Kind == waitSeal {
			reply, err := p.decide(r)
			if err != nil {
				logf("GLENDA:WAIT failure: %v", err)
				return nil, err
			}
			clear(pkt[:])
			if _, err = binary.Encode(pkt[:], binary.LittleEndian, reply); err != nil {
				return nil, err
			}
			return p.copyReply(ctx, a, f, pkt)
		}
	}
	for input := true; ctx.Err() == nil; input = false {
		event, err := platform.LinuxStep(pkt, input)
		if err != nil {
			return nil, err
		}
		switch event {
		case 0:
			runtime.Gosched()
		case 1:
			// Only the explicit failure trial holds the first user trap.
			// Mapping imports (seq 0) still return normally.
			if p.hold && binary.LittleEndian.Uint64(pkt[:]) == 1 {
				logf("GLENDA:LINUX held boot=%d peerBoot=%d op=%d seq=1 reply=none", p.n.Status().Boot, f.Op.Epoch, f.Op.Serial)
				<-ctx.Done()
				return nil, ctx.Err()
			}
			return p.copyReply(ctx, a, f, pkt)
		default:
			return nil, portal.ErrProtocol
		}
	}
	return nil, ctx.Err()
}

func (p *personaProgram) invoke(ctx context.Context, pkt *platform.LinuxContext) error {
	p.mu.Lock()
	p.serial++
	p.busy = pkt != nil
	serial := p.serial
	p.mu.Unlock()
	defer func() { p.mu.Lock(); p.busy = false; p.mu.Unlock() }()
	a := p.link
	if p.n.Association(p.executor) != a || !p.n.Eligible(a.Peer()) {
		return portal.ErrClosed
	}
	f := portal.Frame{Kind: portal.Invoke, SID: linuxSID, Method: 2, Internal: true, Op: portal.Op{Epoch: p.n.Status().Boot, Serial: serial}, Remaining: portal.Unlimited}
	c := portal.Call{}
	if pkt != nil {
		f.Method = 1
		token, err := a.Copy(ctx, f, p.linuxPart(1), pkt[:])
		if err != nil {
			return fmt.Errorf("input: %w", err)
		}
		c.Parts = []portal.Part{{Kind: 1, Bytes: linuxBytes, Token: token}, {Kind: 2, Index: 1, Bytes: linuxBytes}}
	}
	var err error
	f.Body, err = c.MarshalBinary()
	if err != nil {
		return err
	}
	response, err := a.Call(ctx, portal.BusinessLane, f)
	if err != nil {
		if pkt != nil {
			logf("GLENDA:LINUX unresolved boot=%d peerBoot=%d op=%d seq=%d continuation=withheld", f.Op.Epoch, a.Peer().Boot, f.Op.Serial, binary.LittleEndian.Uint64(pkt[:]))
		}
		return err
	}
	if response.Status != 0 {
		return portal.RemoteError(response.Status)
	}
	r, err := portal.ParseResult(response.Body)
	if err != nil || !r.Fits(c) || r.Business != 0 || r.Value != 0 || len(r.Payload) != 0 {
		return portal.ErrProtocol
	}
	if pkt == nil {
		return nil
	}
	if r.Parts[0].Bytes != linuxBytes {
		return portal.ErrProtocol
	}
	t := r.Parts[0].Token
	data, err := a.Take(t, f, p.linuxPart(2))
	if err != nil {
		return err
	}
	copy(pkt[:], data)
	return a.Finish(t)
}

func (p *personaProgram) run(ctx context.Context, id uint64) error {
	if id == 3 {
		return nil
	}
	if err := platform.LinuxStart(); err != nil {
		return fmt.Errorf("LinuxStart: %w", err)
	}
	close(p.ready)
	if id == p.executor {
		select {
		case err := <-p.done:
			return err
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	a := p.n.Association(p.executor)
	if a == nil || !p.n.Eligible(a.Peer()) {
		return portal.ErrClosed
	}
	response, err := a.Call(ctx, portal.ControlLane, portal.Frame{Kind: portal.Bind, Internal: true, Remaining: portal.Unlimited, Op: portal.Op{Epoch: p.n.Status().Boot, Serial: linuxSID}, Body: p.linuxBinding()})
	if err != nil {
		return err
	}
	if response.Status != 0 || len(response.Body) != 8 || binary.LittleEndian.Uint64(response.Body) != linuxSID {
		return fmt.Errorf("persona bind status=%d", response.Status)
	}
	p.mu.Lock()
	p.link = a
	p.serial = linuxSID
	p.mu.Unlock()
	logf("GLENDA:LINUX bound peer=%d", a.Peer().Node)
	if p.owner == 2 {
		return nil
	}
	var local, remote platform.LinuxContext
	pending := false
	for ctx.Err() == nil {
		input := false
		select {
		case e := <-p.done:
			if e != nil {
				return fmt.Errorf("Linux transfer: %w", e)
			}
			local = remote
			p.exited = linuxExit(&local)
			input = true
			pending = false
		default:
		}
		event, err := platform.LinuxStep(&local, input)
		if err != nil {
			return fmt.Errorf("LinuxStep: %w", err)
		}
		switch event {
		case 0:
		case 1:
			if pending {
				return portal.ErrDuplicate
			}
			remote = local
			pending = true
			go func() { p.done <- p.invoke(ctx, &remote) }()
		case 3:
			if pending || !p.web {
				return portal.ErrProtocol
			}
			if err = p.invoke(ctx, &local); err != nil {
				return fmt.Errorf("worker manifest: %w", err)
			}
		case 2:
			if pending || !p.exited {
				return portal.ErrProtocol
			}
			if err = p.invoke(ctx, nil); err != nil {
				return err
			}
			return platform.LinuxStop()
		default:
			return portal.ErrProtocol
		}
		runtime.Gosched()
	}
	return ctx.Err()
}

func linuxNumber(frame *platform.LinuxContext) uint64 {
	nr := 8
	switch runtime.GOARCH {
	case "amd64":
		nr = 0
	case "riscv64":
		nr = 17
	case "loong64":
		nr = 11
	}
	return binary.LittleEndian.Uint64(frame[64+8*nr:])
}

func linuxExit(frame *platform.LinuxContext) bool {
	if runtime.GOARCH == "amd64" {
		return linuxNumber(frame) == 60
	}
	return linuxNumber(frame) == 93
}

func (p *personaProgram) copyReply(ctx context.Context, a *portal.Association, f portal.Frame, pkt *platform.LinuxContext) ([]byte, error) {
	token, err := a.Copy(ctx, f, p.linuxPart(2), pkt[:])
	if err != nil {
		return nil, err
	}
	return (portal.Result{Parts: []portal.Part{{Kind: 2, Index: 1, Bytes: linuxBytes, Token: token}}}).MarshalBinary()
}
