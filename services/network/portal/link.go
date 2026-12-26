package portal

import (
	"context"
	"crypto/subtle"
	"crypto/tls"
	"crypto/x509"
	"net"
	"sync"
	"time"
)

// Class is selected by a trusted local method table. Never derive it from
// a remote priority flag. Member and Progress retain independent capacity.
type Class uint8

const (
	Deny Class = iota
	New
	Progress
	Member
)

type Credits struct{ Normal, Progress, Member uint16 }

// Config is immutable for one association. Verify checks the provisioned
// identity, role and revocation policy on an already verified chain.
type Config struct {
	Cluster       [16]byte
	Self, Remote  Peer
	MemberVersion uint64
	Mode, Profile uint8
	Certificate   tls.Certificate
	Roots         *x509.CertPool
	ServerName    string
	Time          func() time.Time
	Verify        func(Peer, []*x509.Certificate) error
	Classify      func(Peer, uint8, Frame) Class
	Handle        func(context.Context, Peer, uint8, Frame) ([]byte, int32)
	Command       func(context.Context, Peer, uint8, Frame) ([]byte, int32)
	MemberOp      func() (Op, error)
	Authorize     func(Peer, Frame, Transfer) bool
	// SealDigest optionally binds an incoming transfer to bytes already
	// approved at the recipient. It runs after authorization, before any
	// staging lock is held. A zero digest means no additional check.
	SealDigest   func(Peer, Frame, Transfer) [32]byte
	MaxTransfers int
	MaxStaging   uint64
	Credits      Credits
	RCDevice     RCDevice
	Registry     *Registry
}

// RCDevice must verify the configured trusted domain, peer, CM private
// data and isolation before returning. Post receives before READY, including
// room for responses. No windows are granted by this interface.
type RCDevice interface {
	Connect(context.Context, Peer, uint8, bool, [32]byte, int) (QueuePair, error)
}
type QueuePair interface {
	Numbers() (local, remote uint32)
	Arm() error
	Send([]byte) error
	Receive() ([]byte, error) // Returns one complete, caller-owned SEND.
	Close() error             // Interrupts I/O. DMA drain evidence belongs to the device.
}
type pairKey struct {
	cluster       [16]byte
	local, remote uint64
}
type Registry struct {
	mu     sync.Mutex
	active map[pairKey]*Association
}

var localRegistry Registry

func (a *Association) register() bool {
	r := a.cfg.Registry
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.active == nil {
		r.active = make(map[pairKey]*Association)
	}
	if r.active[a.key()] != nil {
		return false
	}
	r.active[a.key()] = a
	return true
}
func (a *Association) key() pairKey {
	return pairKey{a.cfg.Cluster, a.cfg.Self.Node, a.cfg.Remote.Node}
}
func (a *Association) unregister() {
	r := a.cfg.Registry
	r.mu.Lock()
	if r.active[a.key()] == a {
		delete(r.active, a.key())
	}
	r.mu.Unlock()
}
func (c *Config) init() error {
	if c.MaxTransfers == 0 {
		c.MaxTransfers = 4096
	}
	if c.MaxStaging == 0 {
		c.MaxStaging = MaxRecord
	}
	if c.Registry == nil {
		c.Registry = &localRegistry
	}
	if c.Credits == (Credits{}) {
		c.Credits = Credits{16, 8, 4}
	}
	if c.Self.Node == 0 || c.Remote.Node == 0 || c.Self.Node == c.Remote.Node || c.Verify == nil || c.Roots == nil || len(c.Certificate.Certificate) == 0 ||
		c.Mode != Recovery && c.Mode != Normal || c.Mode == Normal && c.Self.Boot == 0 ||
		c.Profile > 1 || c.Profile == 1 && (c.RCDevice == nil || c.Mode == Recovery) ||
		c.Self.Node < c.Remote.Node && c.ServerName == "" ||
		!validCredit(c.Credits.Normal) || !validCredit(c.Credits.Progress) || !validCredit(c.Credits.Member) {
		return ErrDenied
	}
	return nil
}
func validCredit(n uint16) bool { return n >= 1 && n <= 1024 }
func (c *Config) secure(ctx context.Context, raw net.Conn) (*tls.Conn, [32]byte, error) {
	var key [32]byte
	config := &tls.Config{
		MinVersion: tls.VersionTLS13, MaxVersion: tls.VersionTLS13, NextProtos: []string{ALPN}, Time: c.Time,
		Certificates: []tls.Certificate{c.Certificate}, RootCAs: c.Roots, ClientCAs: c.Roots, ClientAuth: tls.RequireAndVerifyClientCert,
		SessionTicketsDisabled: true,
		VerifyConnection: func(cs tls.ConnectionState) error {
			if cs.NegotiatedProtocol != ALPN || len(cs.VerifiedChains) == 0 {
				return ErrDenied
			}
			return c.Verify(c.Remote, cs.VerifiedChains[0])
		},
	}
	var conn *tls.Conn
	if c.Self.Node < c.Remote.Node {
		config.ServerName = c.ServerName
		conn = tls.Client(raw, config)
	} else {
		conn = tls.Server(raw, config)
	}
	if err := conn.HandshakeContext(ctx); err != nil {
		return nil, key, err
	}
	state := conn.ConnectionState()
	b, err := state.ExportKeyingMaterial("EXPORTER-Channel-Binding", nil, 32)
	if err != nil {
		return nil, key, err
	}
	copy(key[:], b)
	return conn, key, nil
}
func (c *Config) hello(lane uint8, link [32]byte) []byte {
	b := make([]byte, 88)
	copy(b, c.Cluster[:])
	le.PutUint64(b[16:], c.Self.Node)
	le.PutUint64(b[24:], c.Self.Boot)
	le.PutUint64(b[32:], c.Remote.Node)
	le.PutUint16(b[40:], 1)
	b[44], b[45], b[46] = lane, c.Profile, c.Mode
	le.PutUint64(b[48:], c.MemberVersion)
	copy(b[56:], link[:])
	return b
}
func (l *lane) exchange(kind uint16, body []byte, accept func([]byte) bool) error {
	f := Frame{Kind: kind, XID: uint64(kind), Body: body}
	if l.a.client() {
		f.Remaining = Unlimited
		if err := WriteFrame(l.tls, f); err != nil {
			return err
		}
		r, err := ReadFrame(l.tls)
		if err != nil {
			return err
		}
		if !f.matches(r) || r.Status != 0 || !accept(r.Body) {
			return ErrProtocol
		}
		l.outSeq = f.XID
	} else {
		r, err := ReadFrame(l.tls)
		if err != nil {
			return err
		}
		f.Reply = true
		if r.Reply || !r.matches(f) || !accept(r.Body) {
			return ErrProtocol
		}
		if err := WriteFrame(l.tls, f); err != nil {
			return err
		}
		l.inSeq = f.XID
	}
	return nil
}
func (l *lane) handshake(ctx context.Context, link [32]byte) ([32]byte, error) {
	var key [32]byte
	c := &l.a.cfg
	var err error
	l.tls, key, err = c.secure(ctx, l.raw)
	if err != nil {
		return key, err
	}
	expected := *c
	expected.Self, expected.Remote = c.Remote, c.Self
	want := expected.hello(l.id, link)
	err = l.exchange(Hello, c.hello(l.id, link), func(b []byte) bool {
		if len(b) != 88 || subtle.ConstantTimeCompare(b[:46], want[:46]) != 1 || b[47] != 0 || subtle.ConstantTimeCompare(b[56:], link[:]) != 1 {
			return false
		}
		if b[46] != Recovery && b[46] != Normal || b[46] == Normal && c.Remote.Boot == 0 {
			return false
		}
		if l.id == ControlLane {
			l.a.recovery = c.Mode == Recovery || b[46] == Recovery
			l.a.version = le.Uint64(b[48:])
			return !l.a.recovery || c.Profile == 0
		}
		return b[46] == Normal
	})
	if err != nil {
		return key, err
	}
	b := make([]byte, 16)
	credits := c.Credits
	if l.id == ControlLane {
		le.PutUint16(b[10:], credits.Progress)
		le.PutUint16(b[12:], credits.Member)
	} else {
		le.PutUint16(b[8:], credits.Normal)
	}
	var local, remote uint32
	if c.Profile == 1 {
		// Bound local in-flight calls by our own budget as well as the peer grant.
		slots := 2 * int(credits.Normal)
		if l.id == ControlLane {
			slots = 2 * (int(credits.Progress) + int(credits.Member))
		}
		l.rc, err = c.RCDevice.Connect(ctx, c.Remote, l.id, l.a.client(), key, slots)
		if err != nil {
			return key, err
		}
		if l.rc == nil {
			return key, ErrDenied
		}
		local, remote = l.rc.Numbers()
		if local == 0 || remote == 0 || local > 0xffffff || remote > 0xffffff {
			return key, ErrDenied
		}
		le.PutUint32(b, local)
		le.PutUint32(b[4:], remote)
	}
	err = l.exchange(Ready, b, func(r []byte) bool {
		if len(r) != 16 || le.Uint32(r) != remote || le.Uint32(r[4:]) != local || le.Uint16(r[14:]) != 0 {
			return false
		}
		n, p, m := le.Uint16(r[8:]), le.Uint16(r[10:]), le.Uint16(r[12:])
		l.peer = Credits{min(n, credits.Normal), min(p, credits.Progress), min(m, credits.Member)}
		if l.id == ControlLane {
			return n == 0 && validCredit(p) && validCredit(m)
		}
		return validCredit(n) && p == 0 && m == 0
	})
	if err == nil && l.rc != nil {
		err = l.rc.Arm()
	}
	return key, err
}
