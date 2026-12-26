package node

import (
	"context"
	"crypto/x509"
	"net"
	"time"

	"glenda/services/management/control"
	"glenda/services/management/system/cluster"
	"glenda/services/network/portal"
)

func (n *Node) network(ctx context.Context, to uint64, lane uint8) (net.Conn, error) {
	if n.cfg.Self < to {
		return n.cfg.Dial(ctx, to, lane)
	}
	return n.cfg.Accept(ctx, to, lane)
}

func (n *Node) connect(p *transport) {
	id := p.member.Node
	// Recovery always starts with boot zero on both sides, including after
	// the other endpoint lost quorum. It never requires a business lane.
	normal := false
	for n.ctx.Err() == nil {
		ctx, cancel := context.WithTimeout(n.ctx, 5*time.Second)
		raw, err := n.network(ctx, id, portal.ControlLane)
		var link *portal.Association
		if err == nil {
			cfg := n.connectionConfig(p, normal)
			link, err = portal.Open(ctx, cfg, raw, func(ctx context.Context) (net.Conn, error) { return n.network(ctx, id, portal.BusinessLane) })
		}
		cancel()
		if err != nil {
			if n.ctx.Err() != nil {
				return
			}
			n.log("member node=%d peer=%d connect: %v", n.cfg.Self, id, err)
			normal = false
			select {
			case <-n.ctx.Done():
				return
			case <-time.After(200 * time.Millisecond):
			}
			continue
		}
		n.mu.Lock()
		p.link = link
		if link.RecoveryOnly() {
			p.recoveries++
		}
		n.mu.Unlock()
		n.log("member node=%d peer=%d tls recovery=%t", n.cfg.Self, id, link.RecoveryOnly())
		normal = n.watch(p, link)
		link.Close()
		n.mu.Lock()
		p.link = nil
		if err = n.raw.Disconnect(id); err != nil {
			n.fail(err)
		}
		n.mu.Unlock()
	}
}

func (n *Node) watch(p *transport, link *portal.Association) bool {
	t := time.NewTicker(200 * time.Millisecond)
	defer t.Stop()
	started := time.Now()
	for {
		select {
		case <-n.ctx.Done():
			return false
		case <-link.Done():
			n.mu.Lock()
			defer n.mu.Unlock()
			return link.RecoveryOnly() && n.readyPeer(p.member.Node) != 0
		case <-t.C:
			n.mu.Lock()
			current, _ := n.raw.View().Lookup(p.member.Node)
			promote := link.RecoveryOnly() && time.Since(started) >= time.Second && n.readyPeer(p.member.Node) != 0
			stale := !link.RecoveryOnly() && (current.Boot != link.Peer().Boot || current.State != cluster.Allowed)
			n.mu.Unlock()
			if promote || stale {
				return promote
			}
		}
	}
}

func (n *Node) readyPeer(id uint64) uint64 {
	r, ok := n.raw.View().Lookup(id)
	if !ok || r.State != cluster.Allowed || !n.valid() {
		return 0
	}
	return r.Boot
}
func (n *Node) connectionConfig(p *transport, normal bool) portal.Config {
	cfg := n.cfg.Business
	cfg.Cluster = n.cfg.Manifest.Cluster
	cfg.Certificate = n.cfg.Certificate
	cfg.Roots = n.cfg.Roots
	cfg.ServerName = p.member.Identity
	cfg.Registry = &n.registry
	cfg.Self = portal.Peer{Node: n.cfg.Self}
	cfg.Remote = portal.Peer{Node: p.member.Node}
	cfg.Mode = portal.Recovery
	cfg.Profile = 0
	cfg.RCDevice = n.cfg.RCDevice
	n.mu.Lock()
	cfg.MemberVersion = n.raw.Progress().Version
	if normal {
		if boot := n.readyPeer(p.member.Node); boot != 0 {
			cfg.Mode = portal.Normal
			cfg.Self.Boot = n.boot
			cfg.Remote.Boot = boot
			cfg.Profile = n.cfg.Profile
		}
	}
	n.mu.Unlock()
	cfg.Verify = func(peer portal.Peer, chain []*x509.Certificate) error {
		if len(chain) == 0 || chain[0].VerifyHostname(p.member.Identity) != nil {
			return portal.ErrDenied
		}
		if signed, err := verifyManifest(n.cfg.Manifest, chain[0], n.cfg.RequireManifest); err != nil || signed != n.cfg.RequireManifest {
			return portal.ErrDenied
		}
		if extra := n.cfg.Business.Verify; extra != nil {
			if err := extra(peer, chain); err != nil {
				return err
			}
		}
		n.mu.Lock()
		defer n.mu.Unlock()
		return n.raw.CheckPeer(peer.Node, p.member.Identity, n.cfg.Manifest.Config, n.cfg.Manifest.Digest())
	}
	cfg.Classify = n.classify
	cfg.Command = n.command
	cfg.MemberOp = func() (portal.Op, error) {
		serial := n.serial.Add(1)
		if serial == 0 {
			return portal.Op{}, portal.ErrDenied
		}
		epoch := cfg.Self.Boot
		if epoch == 0 {
			epoch = n.cfg.Self
		}
		return portal.Op{Epoch: epoch, Serial: serial}, nil
	}
	cfg.Authorize = func(peer portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if t.Purpose == 5 {
			return f.Internal && f.SID == 0 && t.Bytes <= 64<<20
		}
		if cfg.Mode == portal.Recovery {
			return false
		}
		cb := n.cfg.Business.Authorize
		return cb != nil && cb(peer, f, t)
	}
	return cfg
}

func (n *Node) classify(p portal.Peer, lane uint8, f portal.Frame) portal.Class {
	if lane == portal.ControlLane && (f.Kind == portal.MemberMessage || f.Kind == portal.Bulk && f.Internal && f.SID == 0) {
		return portal.Member
	}
	if p.Boot == 0 || n.cfg.Business.Classify == nil {
		return portal.Deny
	}
	c := n.cfg.Business.Classify(p, lane, f)
	if c == portal.Member {
		return portal.Deny
	}
	if c == portal.New {
		if !n.Eligible(p) {
			return portal.Deny
		}
	}
	return c
}

func (n *Node) command(ctx context.Context, p portal.Peer, lane uint8, f portal.Frame) ([]byte, int32) {
	if f.Kind == portal.MemberMessage {
		n.mu.Lock()
		defer n.mu.Unlock()
		b, err := n.raw.Handle(p.Node, f.Method, f.Body)
		switch err {
		case nil:
			return b, 0
		case cluster.ErrAgain:
			return nil, -11
		case cluster.ErrInvalid:
			return nil, -7
		case cluster.ErrDisk:
			n.fail(err)
		}
		return nil, -5
	}
	if p.Boot != 0 && n.cfg.Business.Command != nil {
		return n.cfg.Business.Command(ctx, p, lane, f)
	}
	return nil, -5
}

func (n *Node) Call(ctx context.Context, to uint64, lane uint8, f portal.Frame) (portal.Frame, error) {
	if f.Kind == portal.MemberMessage {
		return portal.Frame{}, portal.ErrDenied
	}
	n.mu.Lock()
	p := n.peers[to]
	var link *portal.Association
	if p != nil {
		link = p.link
	}
	n.mu.Unlock()
	if link == nil || link.RecoveryOnly() {
		return portal.Frame{}, portal.ErrClosed
	}
	if f.Kind == portal.Control {
		if lane != portal.ControlLane {
			return portal.Frame{}, portal.ErrDenied
		}
		return link.Command(ctx, f)
	}
	return link.Call(ctx, lane, f)
}
func (n *Node) Control(ctx context.Context, to uint64, q control.Request) ([]byte, error) {
	b, err := q.MarshalBinary()
	if err != nil {
		return nil, err
	}
	out, err := n.Call(ctx, to, portal.ControlLane, portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(q.Op), Method: q.Method, Body: b, Remaining: portal.Unlimited})
	if err != nil {
		return nil, err
	}
	if out.Status != 0 {
		return nil, portal.RemoteError(out.Status)
	}
	return out.Body, nil
}

// Association returns the live ordinary association for authorized bulk
// transfers. The caller must tolerate closure and never reuse tokens across
// a reconnect. Recovery associations are deliberately not exported.
func (n *Node) Association(to uint64) *portal.Association {
	n.mu.Lock()
	defer n.mu.Unlock()
	p := n.peers[to]
	if p == nil || p.link == nil || p.link.RecoveryOnly() {
		return nil
	}
	return p.link
}

// Eligible reports whether a new association or operation could pass the
// membership gate now. The owner must still validate its own authority.
func (n *Node) Eligible(p portal.Peer) bool {
	n.mu.Lock()
	defer n.mu.Unlock()
	return p.Boot != 0 && n.readyPeer(p.Node) == p.Boot
}

// Recoveries counts completed, authenticated recovery handshakes. It does
// not grant admission and says nothing about current quorum.
func (n *Node) Recoveries(id uint64) uint64 {
	n.mu.Lock()
	defer n.mu.Unlock()
	if p := n.peers[id]; p != nil {
		return p.recoveries
	}
	return 0
}
