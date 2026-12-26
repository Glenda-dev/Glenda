// Package node connects a local system member to authenticated Portal lanes.
// It creates no voting proxies. One instance runs inside each Glenda guest.
package node

import (
	"context"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"errors"
	"fmt"
	"net"
	"sync"
	"sync/atomic"
	"time"

	"glenda/services/management/system/cluster"
	"glenda/services/network/portal"
)

type Config struct {
	RequireManifest bool
	Self            uint64
	Manifest        cluster.Manifest
	Fresh           bool
	Disk            cluster.Disk
	Dial, Accept    func(context.Context, uint64, uint8) (net.Conn, error)
	Certificate     tls.Certificate
	Roots           *x509.CertPool
	Profile         uint8
	RCDevice        portal.RCDevice
	Business        portal.Config
	Logf            func(string, ...any)
}

func Three(id [16]byte) cluster.Manifest {
	m := cluster.Manifest{Cluster: id, Config: 1}
	for i := uint64(1); i <= 3; i++ {
		name := fmt.Sprintf("node%d.glenda.test", i)
		m.Members = append(m.Members, cluster.Member{Node: i, Identity: name, Address: name, Voter: true, Initial: true})
	}
	return m
}

type Status struct {
	Self, Boot, Leader, Term, Commit, Applied, Version, Config uint64
	Valid                                                      bool
	Connected, Normal                                          int
	Err                                                        error
}
type transport struct {
	member     cluster.Member
	link       *portal.Association
	recoveries uint64
	send       chan queued
}
type queued struct {
	link *portal.Association
	out  cluster.Outbound
}

type Node struct {
	cfg                 Config
	ctx                 context.Context
	stop                context.CancelFunc
	wg                  sync.WaitGroup
	mu                  sync.Mutex
	started             time.Time
	registry            portal.Registry
	peers               map[uint64]*transport
	raw                 *cluster.Node
	lease               *cluster.Lease
	boot                uint64
	nonce               cluster.ID
	registration        []byte
	pending             [3]*challenge
	sequence, confirmed uint64
	force               bool
	wake                chan struct{}
	cursor              int
	readAt              time.Time
	err                 error
	serial              atomic.Uint64
}

func Open(ctx context.Context, c Config) (*Node, error) {
	if c.Dial == nil || c.Accept == nil || c.Roots == nil || len(c.Certificate.Certificate) == 0 || c.Profile > 1 || c.Profile == 1 && c.RCDevice == nil {
		return nil, cluster.ErrInvalid
	}
	leaf, err := x509.ParseCertificate(c.Certificate.Certificate[0])
	if err != nil {
		return nil, err
	}
	c.RequireManifest, err = verifyManifest(c.Manifest, leaf, c.RequireManifest)
	if err != nil {
		return nil, err
	}
	n := &Node{wake: make(chan struct{}, 1), cfg: c, started: time.Now(), peers: map[uint64]*transport{}}
	for _, m := range c.Manifest.Members {
		if m.Node != c.Self {
			n.peers[m.Node] = &transport{member: m, send: make(chan queued, 128)}
		}
	}
	if _, err := rand.Read(n.nonce[:]); err != nil {
		return nil, err
	}
	n.raw, err = cluster.OpenAsync(c.Manifest, c.Self, c.Fresh, c.Disk, n.enqueue)
	if err != nil {
		return nil, err
	}
	n.ctx, n.stop = context.WithCancel(ctx)
	for _, p := range n.peers {
		n.wg.Go(func() { n.connect(p) })
		n.wg.Go(func() { n.send(p) })
	}
	n.wg.Go(n.loop)
	n.wg.Go(n.confirmLoop)
	return n, nil
}
func (n *Node) log(format string, args ...any) {
	if n.cfg.Logf != nil {
		n.cfg.Logf(format, args...)
	}
}
func (n *Node) now() uint64 { return uint64(time.Since(n.started)) }
func (n *Node) valid() bool {
	return n.ctx.Err() == nil && n.err == nil && n.lease != nil && n.lease.Observe(n.raw.View()) == nil && n.lease.Valid(n.now())
}

func (n *Node) Status() Status {
	n.mu.Lock()
	defer n.mu.Unlock()
	p := n.raw.Progress()
	s := Status{Self: n.cfg.Self, Boot: n.boot, Leader: p.Leader, Term: p.Term, Commit: p.Commit, Applied: p.Applied, Version: p.Version, Config: p.Config, Valid: n.valid(), Err: n.err}
	for _, x := range n.peers {
		if x.link != nil {
			s.Connected++
			if !x.link.RecoveryOnly() {
				s.Normal++
			}
		}
	}
	return s
}
func (n *Node) View() cluster.View { n.mu.Lock(); defer n.mu.Unlock(); return n.raw.View() }
func (n *Node) WaitReady(ctx context.Context) error {
	tick := time.NewTicker(25 * time.Millisecond)
	defer tick.Stop()
	for {
		s := n.Status()
		if s.Err != nil {
			return s.Err
		}
		if s.Valid {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-n.ctx.Done():
			return n.ctx.Err()
		case <-tick.C:
		}
	}
}
func (n *Node) Close() error {
	n.stop()
	n.wg.Wait()
	return n.Status().Err
}
func (n *Node) Invalidate() {
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.lease != nil {
		n.lease.Invalidate()
	}
	n.pending = [3]*challenge{}
	n.readAt = time.Time{}
}

func (n *Node) enqueue(o cluster.Outbound) error {
	p := n.peers[o.To]
	if p == nil || p.link == nil {
		return portal.ErrClosed
	}
	select {
	case p.send <- queued{p.link, o}:
		return nil
	default:
		return portal.ErrCredit
	}
}
func (n *Node) send(p *transport) {
	for {
		select {
		case <-n.ctx.Done():
			return
		case x := <-p.send:
			_, err := n.rpc(x.link, 1, x.out.Body)
			n.mu.Lock()
			if p.link == x.link {
				if e := n.raw.Ack(x.out.To, x.out.Seq, err == nil); e != nil && e != cluster.ErrDenied {
					n.fail(e)
				}
			}
			n.mu.Unlock()
		}
	}
}
func (n *Node) fail(err error) {
	n.err = err
	n.log("member node=%d stopped: %v", n.cfg.Self, err)
	n.stop()
}
func (n *Node) loop() {
	tick := time.NewTicker(100 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-n.ctx.Done():
			return
		case <-tick.C:
			n.mu.Lock()
			err := n.raw.Tick()
			if err != nil {
				n.fail(err)
				n.mu.Unlock()
				return
			}
			n.mu.Unlock()
		}
	}
}

// A slow remote registration or majority confirmation must not stall the
// local election clock. Every RawNode interaction is still serialized by mu.
func (n *Node) confirmLoop() {
	tick := time.NewTicker(100 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-n.ctx.Done():
			return
		case <-n.wake:
			n.maintain()
		case <-tick.C:
			n.maintain()
		}
	}
}

func (n *Node) rpc(a *portal.Association, method uint32, body []byte) ([]byte, error) {
	ctx, cancel := context.WithTimeout(n.ctx, 500*time.Millisecond)
	defer cancel()
	f, err := a.Command(ctx, portal.Frame{Kind: portal.MemberMessage, Method: method, Body: body, Remaining: uint64(500 * time.Millisecond)})
	if err != nil {
		return nil, err
	}
	switch f.Status {
	case 0:
		return f.Body, nil
	case -11:
		return nil, cluster.ErrAgain
	default:
		return nil, cluster.ErrDenied
	}
}

// Ask the discovered leader through its authenticated association. Calls to
// the local leader take the same MEMBER handler without a loopback socket.
func (n *Node) ask(id uint64, method uint32, body []byte) ([]byte, error) {
	if id == n.cfg.Self {
		return n.raw.Handle(id, method, body)
	}
	p := n.peers[id]
	if p == nil || p.link == nil {
		return nil, cluster.ErrAgain
	}
	a := p.link
	n.mu.Unlock()
	defer n.mu.Lock()
	return n.rpc(a, method, body)
}

func (n *Node) maintain() {
	n.mu.Lock()
	defer n.mu.Unlock()
	leader := n.raw.Leader()
	if leader == 0 {
		return
	}
	if n.boot == 0 {
		if n.registration == nil {
			b, err := n.raw.BeginBoot(n.nonce)
			if err != nil {
				if errors.Is(err, cluster.ErrDisk) {
					n.fail(err)
				}
				return
			}
			n.registration = b
		}
		resp, err := n.ask(leader, 2, n.registration)
		if err != nil || len(resp) != 16 {
			return
		}
		boot := binary.LittleEndian.Uint64(resp)
		v := n.raw.View()
		self, ok := v.Lookup(n.cfg.Self)
		if !ok || self.Nonce != n.nonce || self.Boot != boot || boot == 0 || binary.LittleEndian.Uint64(resp[8:]) != boot {
			return
		}
		n.boot = boot
		n.lease = cluster.NewLease(v.Cluster, n.cfg.Self, boot, v.Config)
		n.raw.BindLease(n.lease, n.now)
		n.log("member node=%d boot=%d leader=%d", n.cfg.Self, n.boot, leader)
	}
	for i, ch := range n.pending {
		if ch != nil && time.Since(ch.sent) >= 3*time.Second {
			n.log("member node=%d request=%d expired attempts=%d", n.cfg.Self, ch.sequence, ch.tries)
			n.pending[i] = nil
		}
	}
	if n.force || time.Since(n.readAt) >= time.Second {
		for i, ch := range n.pending {
			if ch != nil {
				continue
			}
			var nonce cluster.ID
			if _, err := rand.Read(nonce[:]); err != nil {
				n.fail(err)
				return
			}
			now := time.Now()
			var b []byte
			var err error
			if n.force {
				b, err = n.lease.StartNow(n.now(), nonce)
			} else {
				b, err = n.lease.Start(n.now(), nonce)
			}
			if err == nil {
				n.sequence++
				n.pending[i] = &challenge{body: b, sequence: n.sequence, sent: now}
				n.cursor = i
				n.readAt = now
				n.force = false
			}
			break
		}
	}
	for range n.pending {
		i := n.cursor
		n.cursor = (n.cursor + 1) % len(n.pending)
		ch := n.pending[i]
		if ch == nil {
			continue
		}
		ch.tries++
		resp, err := n.ask(leader, 3, ch.body)
		if n.pending[i] != ch {
			return
		}
		if err != nil {
			if ch.tries%10 == 0 {
				n.log("member node=%d leader=%d request=%d waiting=%v age_ms=%d", n.cfg.Self, leader, ch.sequence, err, time.Since(ch.sent).Milliseconds())
			}
			return
		}
		n.pending[i] = nil
		err = n.lease.Confirm(n.now(), resp)
		if err == cluster.ErrNeedView {
			b, e := n.ask(leader, 4, n.lease.ViewRequest())
			if e != nil {
				return
			}
			err = n.lease.Install(n.now(), b)
		}
		if err == nil {
			n.confirmed = max(n.confirmed, ch.sequence)
			n.log("member node=%d readIndex=%d version=%d request=%d age_ms=%d tries=%d", n.cfg.Self, binary.LittleEndian.Uint64(resp[16:]), binary.LittleEndian.Uint64(resp[24:]), ch.sequence, time.Since(ch.sent).Milliseconds(), ch.tries)
		}
		return
	}
}

type challenge struct {
	body     []byte
	sequence uint64
	sent     time.Time
	tries    int
}

// WaitFresh waits for a majority confirmation initiated after this call.
// It preserves any existing lease and coalesces simultaneous waiters.
func (n *Node) WaitFresh(ctx context.Context) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	n.mu.Lock()
	before := n.sequence
	n.force = true
	n.mu.Unlock()
	select {
	case n.wake <- struct{}{}:
	default:
	}
	tick := time.NewTicker(25 * time.Millisecond)
	defer tick.Stop()
	for {
		n.mu.Lock()
		err := n.err
		ok := n.confirmed > before && n.valid()
		n.mu.Unlock()
		if err != nil {
			return err
		}
		if ok {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-n.ctx.Done():
			return n.ctx.Err()
		case <-tick.C:
		}
	}
}

// Relinquish moves leadership away from the departing service and obtains
// a new majority read after the change. Transport reachability alone does
// not count as a surviving vote.
func (n *Node) Relinquish(ctx context.Context) error {
	tick := time.NewTicker(100 * time.Millisecond)
	defer tick.Stop()
	var tried time.Time
	for {
		s := n.Status()
		if s.Err != nil {
			return s.Err
		}
		if s.Leader != 0 && s.Leader != n.cfg.Self {
			if err := n.WaitFresh(ctx); err != nil {
				return err
			}
			if l := n.Status().Leader; l != 0 && l != n.cfg.Self {
				return nil
			}
		}
		if s.Leader == n.cfg.Self && time.Since(tried) >= time.Second {
			n.mu.Lock()
			for id, p := range n.peers {
				if p.link == nil || p.link.RecoveryOnly() {
					continue
				}
				err := n.raw.TransferLeadership(id)
				if err == nil {
					tried = time.Now()
					break
				}
				if err != cluster.ErrAgain {
					n.mu.Unlock()
					return err
				}
			}
			n.mu.Unlock()
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-n.ctx.Done():
			return n.ctx.Err()
		case <-tick.C:
		}
	}
}
