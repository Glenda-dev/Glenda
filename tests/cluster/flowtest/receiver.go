package flowtest

import (
	"bytes"
	"context"
	"crypto/sha256"
	"sync"
	"time"

	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

// Receiver belongs to C. Only the designated A boot can bind this private
// fixture. Stalls happen before BEGIN returns a token and outside every
// service lock. No request is blocked waiting on a reverse RPC.
type Receiver struct {
	mu                        sync.Mutex
	assoc                     *portal.Association
	port                      consumer
	open, accepted, cancelled bool
	held                      [2]bool
	release                   chan struct{}
	logf                      func(string, ...any)
}

func binding(a, c portal.Peer) ([]byte, error) {
	return (portal.Binding{Actor: portal.ID(ref(a.Boot, 20).ID), Partition: portal.ID(ref(a.Boot, 21).ID),
		Branch: portal.ID(ref(c.Boot, 22).ID), BranchGen: 1, Object: portal.Ref{ID: portal.ID(ref(c.Boot, 11).ID)}, OwnerGen: 1,
		Protocol: "glenda.event.Port@1.0.0", Methods: []uint32{1, 3}}).MarshalBinary()
}

func transfer(a portal.Peer, i uint64) (portal.Frame, portal.Transfer) {
	o := op(a.Boot, 30+i)
	return portal.Frame{Internal: true, Op: o, Remaining: portal.Unlimited},
		portal.Transfer{Purpose: 4, Mode: 1, Bytes: 4096, Context: portal.ID{Issuer: o.Epoch, Serial: o.Serial}}
}
func content(i uint64) []byte  { return bytes.Repeat([]byte{byte(0x58 + i)}, 4096) }
func ours(f portal.Frame) bool { return f.Op.Serial>>56 == namespace>>56 }

func Configure(cfg *node.Config, link func() *portal.Association, logf func(string, ...any)) {
	p := &Receiver{release: make(chan struct{}), logf: logf}
	base := cfg.Business
	cfg.Business.Credits = portal.Credits{Normal: 2, Progress: 8, Member: 4}
	cfg.Business.Classify = func(peer portal.Peer, l uint8, f portal.Frame) portal.Class {
		if !ours(f) {
			return base.Classify(peer, l, f)
		}
		switch f.Kind {
		case portal.Bind:
			return portal.New
		case portal.Unbind, portal.Check, portal.Cancel:
			return portal.Progress
		case portal.Invoke:
			if l == portal.ControlLane && f.Method == 3 {
				return portal.Progress
			}
			if l == portal.BusinessLane && f.Method == 1 {
				return portal.New
			}
		case portal.Bulk:
			if f.Internal && l == portal.BusinessLane && f.SID == 0 {
				if f.Method == portal.Release || f.Method == portal.Status {
					return portal.Progress
				}
				return portal.New
			}
		}
		return portal.Deny
	}
	cfg.Business.Handle = func(ctx context.Context, peer portal.Peer, lane uint8, f portal.Frame) ([]byte, int32) {
		if !ours(f) && base.Handle != nil {
			return base.Handle(ctx, peer, lane, f)
		}
		if !ours(f) || cfg.Self != 3 || peer.Node != 1 || peer.Boot != f.Op.Epoch {
			return nil, -5
		}
		a := link()
		if a == nil || a.Peer() != peer {
			return nil, -5
		}
		return p.handle(a, f)
	}
	cfg.Business.Authorize = func(peer portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if !ours(f) {
			return base.Authorize(peer, f, t)
		}
		if cfg.Self != 3 || peer.Node != 1 || f.Op.Epoch != peer.Boot {
			return false
		}
		i := f.Op.Serial - namespace - 30
		want, req := transfer(peer, i)
		if i > 2 || f.Op != want.Op || t != req {
			return false
		}
		a := link()
		if a == nil || a.Peer() != peer {
			return false
		}
		return p.stall(a, i)
	}
	cfg.Business.SealDigest = func(peer portal.Peer, f portal.Frame, t portal.Transfer) [32]byte {
		if ours(f) {
			return sha256.Sum256(content(f.Op.Serial - namespace - 30))
		}
		if base.SealDigest != nil {
			return base.SealDigest(peer, f, t)
		}
		return [32]byte{}
	}
}

func (p *Receiver) stall(a *portal.Association, i uint64) bool {
	p.mu.Lock()
	if a != p.assoc || !p.accepted {
		p.mu.Unlock()
		return false
	}
	if i == 2 {
		// The separate staging exercise starts after the two stalls.
		ok := !p.open && p.port.acked
		p.mu.Unlock()
		return ok
	}
	if !p.open || p.held[i] {
		p.mu.Unlock()
		return false
	}
	p.held[i] = true
	if p.held[0] && p.held[1] {
		if err := p.port.complete(); err != nil {
			p.logf("GLENDA:FLOW C completion error=%v", err)
			p.mu.Unlock()
			return false
		}
		p.logf("GLENDA:FLOW C source=%d held=2/2 op=%d:%d W3=1 claim=%d", a.Peer().Boot, a.Self().Boot, namespace+13, p.port.claim)
	}
	p.mu.Unlock()
	select {
	case <-a.Done():
		return false
	case <-time.After(30 * time.Second):
		return false
	case <-p.release:
		return true
	}
}

func (p *Receiver) handle(a *portal.Association, f portal.Frame) ([]byte, int32) {
	p.mu.Lock()
	defer p.mu.Unlock()
	src, dst := a.Peer(), a.Self()
	if f.Kind == portal.Bind {
		b, e := binding(src, dst)
		if p.assoc != nil || e != nil || !bytes.Equal(b, f.Body) || f.Op != op(src.Boot, 1) || !f.Internal {
			return nil, -5
		}
		p.assoc, p.open = a, true
		return le.AppendUint64(nil, namespace+1), 0
	}
	if a != p.assoc || !p.open || f.SID != namespace+1 {
		return nil, portal.NoBinding
	}
	switch f.Kind {
	case portal.Unbind:
		if !f.Internal || len(f.Body) != 0 || !p.cancelled || !p.port.acked || f.Op != op(src.Boot, 5) {
			return nil, -5
		}
		p.open = false
		p.logf("GLENDA:FLOW C source=%d held=2/2 cancelled=true acknowledged=true release=2", src.Boot)
		close(p.release)
		return nil, 0
	case portal.Invoke:
		call, err := portal.ParseCall(f.Body)
		if err != nil || len(call.Parts) != 0 {
			return nil, -7
		}
		if f.Method == 3 {
			if !p.cancelled || p.port.claim == 0 || !call.Signature(f, 8, false, nil) {
				return nil, -5
			}
			return p.port.ack(le.Uint64(call.Values))
		}
		if p.accepted || f.Method != 1 || f.Op != op(src.Boot, 2) || !call.Signature(f, 40, true, nil) || !bytes.Equal(call.Values, takeValues(f.Op)) {
			return nil, -7
		}
		if err := p.port.arm(src, dst); err != nil {
			return nil, -5
		}
		p.accepted = true
		return nil, portal.InProgress
	case portal.Cancel, portal.Check:
		if !p.accepted || f.Internal || f.Method != 1 || f.Op != op(src.Boot, 2) || len(f.Body) != 0 {
			return nil, -5
		}
		if f.Kind == portal.Cancel {
			p.cancelled = true
			return nil, 0
		}
		if p.port.result == nil {
			return nil, portal.InProgress
		}
		return p.port.result, 0
	}
	return nil, -5
}
