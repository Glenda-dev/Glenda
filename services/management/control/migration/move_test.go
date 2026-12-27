package migration

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"errors"
	"glenda/services/network/portal"
	"math/big"
	"net"
	"sync/atomic"
	"testing"
	"time"
)

type testNetwork struct{ a *portal.Association }

func (n testNetwork) Association(to uint64) *portal.Association {
	if n.a.Peer().Node != to {
		return nil
	}
	return n.a
}

type movePlatform struct {
	growth            atomic.Int32
	sealed, published atomic.Int32
	staged            [4]uint64
	remove            bool
	Platform
	node                                        uint64
	bound, retired, started, stopped, installed atomic.Int32
}

func (p *movePlatform) PrepareGrowth(seq uint64, r [4]uint64, remove bool) error {
	i := uint64(p.growth.Load())
	va := 0x6000000 + i*4096
	if i == 4 {
		va = 0x6001000
	}
	if p.staged[0] != 0 || seq != uint64(p.published.Load())+2 || r[1] != 4096 || r[2] != 3 || !remove && (r[0] != va || r[3] != (20<<20)+i*4096) {
		return ErrInvalid
	}
	p.staged, p.remove = r, remove
	return nil
}
func (p *movePlatform) SealGrowth(seq uint64) error {
	if !p.remove || p.staged[0] == 0 || seq != uint64(p.published.Load())+2 {
		return ErrInvalid
	}
	p.sealed.Add(1)
	return nil
}
func (p *movePlatform) PublishGrowth(seq uint64) error {
	if p.staged[0] == 0 || seq != uint64(p.published.Load())+2 || p.remove && p.sealed.Load() == 0 {
		return ErrInvalid
	}
	if !p.remove {
		p.growth.Add(1)
	}
	p.staged = [4]uint64{}
	p.published.Add(1)
	return nil
}
func (p *movePlatform) Regions(pid uint64) ([][4]uint64, error) {
	return [][4]uint64{{0x3600000, 2 << 20, 3, 0}, {0x3800000, 256 << 10, 3, 2 << 20}, {0x4000000, 16 << 20, 3, 4 << 20}}, nil
}
func (p *movePlatform) Stop(pid, tid uint64) ([]byte, [3]uint64, error) {
	if p.node != 1 || p.stopped.Add(1) != 1 {
		return nil, [3]uint64{}, ErrInvalid
	}
	b, e := binary.Append(nil, le, Context{Machine: 183, PC: 0x1f020, SP: 0x37ffee0, ExtKind: 2, ExtBytes: 520})
	return append(b, make([]byte, 520)...), [3]uint64{1, 2, 3}, e
}
func (p *movePlatform) Bind(pid, va, n, f, off, epoch, alloc, join, mode uint64) error {
	if mode != p.node || epoch != 11 || alloc != 1 || join != 1 || p.node == 1 && p.stopped.Load() != 1 {
		return ErrInvalid
	}
	p.bound.Add(1)
	return nil
}
func (p *movePlatform) Install(pid, tid uint64, b []byte) ([3]uint64, error) {
	if len(b) != 872 || le.Uint64(b[8:]) != 0x1f020 || p.bound.Load() != 3 || p.node != 2 || p.installed.Add(1) != 1 {
		return [3]uint64{}, ErrInvalid
	}
	return [3]uint64{4, 5, 6}, nil
}
func (p *movePlatform) Resume(pid, tid, g uint64, w [3]uint64) error {
	if w != ([3]uint64{4, 5, 6}) || g != 2 || p.node != 2 || p.installed.Load() != 1 || p.started.Add(1) != 1 {
		return ErrInvalid
	}
	return nil
}
func (p *movePlatform) InspectStart(pid, tid, g uint64) (bool, bool) {
	return p.started.Load() == 1, true
}
func (p *movePlatform) Retire(pid, tid uint64, w [3]uint64) error {
	if w != ([3]uint64{1, 2, 3}) || p.node != 1 || p.retired.Add(1) != 1 {
		return ErrInvalid
	}
	return nil
}
func TestMoveOverPortal(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	pa, pb := &movePlatform{node: 1}, &movePlatform{node: 2}
	config := func(p *movePlatform) MoveConfig {
		return MoveConfig{Growth: p, ReplayMaps: true, Faults: true, Local: p.node, Platform: p, Profile: [8]uint64{183, 2, 520, 4}, App: [16]byte{1}, Build: digest, Admit: func() bool { return true }, Log: t.Logf}
	}
	a, err := NewMove(config(pa))
	if err != nil {
		t.Fatal(err)
	}
	b, err := NewMove(config(pb))
	if err != nil {
		t.Fatal(err)
	}
	connectMoves(t, ctx, a, b)
	checkCohortGrowth(t, ctx, cancel, a, b, pa, pb)
}

func connectMoves(t *testing.T, ctx context.Context, a, b *Move, cohort ...[2]*Move) {
	t.Helper()
	var err error
	var certs [3]tls.Certificate
	roots := x509.NewCertPool()
	for n := 1; n <= 2; n++ {
		pub, priv, err := ed25519.GenerateKey(rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		cert := &x509.Certificate{SerialNumber: big.NewInt(int64(n)), DNSNames: []string{"native.test"}, NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(time.Hour)}
		der, err := x509.CreateCertificate(rand.Reader, cert, cert, pub, priv)
		if err != nil {
			t.Fatal(err)
		}
		leaf, err := x509.ParseCertificate(der)
		if err != nil {
			t.Fatal(err)
		}
		roots.AddCert(leaf)
		certs[n] = tls.Certificate{Certificate: [][]byte{der}, PrivateKey: priv, Leaf: leaf}
	}
	cfg := func(e *Move, n, m uint64) portal.Config {
		pc := e.Configure(portal.Config{Self: portal.Peer{Node: n, Boot: n + 10}, Remote: portal.Peer{Node: m, Boot: m + 10}, Mode: portal.Normal, ServerName: "native.test", Certificate: certs[n], Roots: roots, Verify: func(p portal.Peer, chain []*x509.Certificate) error {
			if p.Node != m || !chain[0].Equal(certs[m].Leaf) {
				return errors.New("unexpected peer")
			}
			return nil
		}})
		for _, pair := range cohort {
			pc = pair[n-1].Configure(pc)
		}
		return pc
	}
	c, d := net.Pipe()
	x, y := net.Pipe()
	done := make(chan struct{})
	var la *portal.Association
	go func() {
		defer close(done)
		la, err = portal.Open(ctx, cfg(a, 1, 2), c, func(context.Context) (net.Conn, error) { return x, nil })
	}()
	lb, e := portal.Open(ctx, cfg(b, 2, 1), d, func(context.Context) (net.Conn, error) { return y, nil })
	<-done
	if e != nil || err != nil {
		t.Fatal(e, err)
	}
	t.Cleanup(func() { la.Close(); lb.Close() })
	a.Attach(testNetwork{la})
	b.Attach(testNetwork{lb})
	for _, pair := range cohort {
		pair[0].Attach(testNetwork{la})
		pair[1].Attach(testNetwork{lb})
	}
}

func checkCohortGrowth(t *testing.T, ctx context.Context, cancel context.CancelFunc, a, b *Move, pa, pb *movePlatform) {
	t.Helper()
	ch := make(chan error, 2)
	go func() { ch <- a.Run(ctx) }()
	go func() { ch <- b.Run(ctx) }()
	for range 2 {
		if e := <-ch; e != nil {
			t.Error(e)
			cancel()
		}
	}
	for _, m := range []int{7, 50, 51, 52, 53, 60, 61} {
		if a.session.Load().discarded[m].Load() != ^uint64(0) && b.session.Load().discarded[m].Load() != ^uint64(0) {
			t.Error("did not exercise lost reply", m)
		}
	}
	for i := uint64(0); i < 4; i++ {
		region := [4]uint64{0x6000000 + i*4096, 4096, 3, (20 << 20) + i*4096}
		if err := b.Grow(ctx, region); err == nil {
			t.Fatal("target expanded source layout")
		}
		if err := a.Grow(ctx, region); err != nil {
			t.Fatal(err)
		}
		if len(b.Updated(nil)) != int(i)+1 || b.Updated(nil)[i] != region {
			t.Fatal("target missing live mapping")
		}
	}
	victim := a.Updated(nil)[1]
	if err := b.Unmap(ctx, victim); err == nil {
		t.Fatal("target chose deletion")
	}
	if err := a.Unmap(ctx, victim); err != nil {
		t.Fatal(err)
	}
	if err := a.Unmap(ctx, victim); err == nil {
		t.Fatal("unmapped tombstone twice")
	}
	for _, m := range []*Move{a, b} {
		live := m.Updated(nil)
		if m.MapSequence() != 6 || len(live) != 3 || live[1][0] != victim[0]+4096 {
			t.Fatalf("unmap visible at wrong cut %d %+v", m.MapSequence(), live)
		}
	}
	for _, p := range []*movePlatform{pa, pb} {
		if p.sealed.Load() != 1 || p.published.Load() != 5 {
			t.Fatalf("bad fence count %d, publications %d", p.sealed.Load(), p.published.Load())
		}
	}
	for _, method := range []int{62, 63} {
		if b.session.Load().discarded[method].Load() != ^uint64(0) {
			t.Fatal("missing reconciliation", method)
		}
	}
	if err := a.Grow(ctx, [4]uint64{0x6000000, 4096, 3, 20 << 20}); err == nil {
		t.Fatal("accepted reused mapping")
	}
	if pa.growth.Load() != 4 || pb.growth.Load() != 4 {
		t.Fatal("duplicate growth")
	}
	replacement := victim
	replacement[3] = (20 << 20) + 4*4096
	for _, bad := range [][4]uint64{
		victim,
		{victim[0], 8192, 3, replacement[3]},
		{victim[0] + 4096, 4096, 3, replacement[3]},
	} {
		if err := a.Grow(ctx, bad); err == nil {
			t.Fatal("accepted stale backing or overlapping extent", bad)
		}
	}
	if err := a.Grow(ctx, replacement); err != nil {
		t.Fatal(err)
	}
	if err := a.Unmap(ctx, victim); err == nil {
		t.Fatal("old unmap reached the replacement")
	}
	for _, m := range []*Move{a, b} {
		live := m.Updated(nil)
		if m.MapSequence() != 7 || len(live) != 4 || live[1] != replacement || live[2][0] != victim[0]+4096 {
			t.Fatalf("remap lost address order or backing %d %+v", m.MapSequence(), live)
		}
	}
	for _, p := range []*movePlatform{pa, pb} {
		if p.growth.Load() != 5 || p.sealed.Load() != 1 || p.published.Load() != 6 {
			t.Fatal("late map mutated an installed translation")
		}
	}
	if !b.session.Load().releaseLost.Load() {
		t.Fatal("missing 0522 reconciliation")
	}
	if pa.retired.Load() != 1 || pb.started.Load() != 1 || pa.stopped.Load() != 1 || pb.installed.Load() != 1 {
		t.Fatal("incomplete transfer")
	}
}
