package portal

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"errors"
	"fmt"
	"io"
	"math/big"
	"net"
	"testing"
	"time"
)

func TestWire(t *testing.T) {
	f := Frame{Kind: Hello, XID: 1, Remaining: Unlimited, Body: make([]byte, 88)}
	b, err := f.MarshalBinary()
	if err != nil || len(b) != 144 || !bytes.Equal(b[:8], []byte{144, 0, 0, 0, 1, 0, 0, 0}) {
		t.Fatal(err, b)
	}
	all := bytes.NewBuffer(nil)
	for i := 0; i < 2; i++ {
		all.Write(b)
	}
	r := io.MultiReader(bytes.NewReader(all.Next(3)), bytes.NewReader(all.Next(54)), all)
	for i := 0; i < 2; i++ {
		if g, err := ReadFrame(r); err != nil || g.Kind != Hello || g.Remaining != Unlimited {
			t.Fatal(g, err)
		}
	}
	for _, i := range []int{0, 3, 6, 7, 16, 24, 32, 52} {
		bad := bytes.Clone(b)
		bad[i] ^= 0x80
		if _, err := ParseFrame(bad); err == nil {
			t.Fatal(i)
		}
	}
	if _, err := ParseFrame(append(b, 0)); err == nil {
		t.Fatal("trailing byte")
	}
	f.Reply = true
	f.Remaining = 0
	f.Body = nil
	for _, s := range []int32{-16, -23, -100, -106, 1} {
		f.Status = s
		if _, err := f.MarshalBinary(); err == nil {
			t.Fatal(s)
		}
	}
}
func configs(t *testing.T) (Config, Config) {
	t.Helper()
	now := time.Now()
	issue := func(n int, ca *x509.Certificate, key ed25519.PrivateKey) (tls.Certificate, *x509.Certificate) {
		pub, priv, err := ed25519.GenerateKey(rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		name := fmt.Sprintf("peer%d.test", n)
		cert := &x509.Certificate{SerialNumber: big.NewInt(int64(n + 1)), Subject: pkix.Name{CommonName: name}, DNSNames: []string{name}, NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour), KeyUsage: x509.KeyUsageDigitalSignature}
		if ca == nil {
			cert.BasicConstraintsValid = true
			cert.IsCA = true
			cert.KeyUsage |= x509.KeyUsageCertSign
			ca = cert
			key = priv
		}
		der, err := x509.CreateCertificate(rand.Reader, cert, ca, pub, key)
		if err != nil {
			t.Fatal(err)
		}
		x, err := x509.ParseCertificate(der)
		if err != nil {
			t.Fatal(err)
		}
		return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: priv, Leaf: x}, x
	}
	key, ca := issue(0, nil, nil)
	roots := x509.NewCertPool()
	roots.AddCert(ca)
	makeConfig := func(n int) Config {
		cert, _ := issue(n, ca, key.PrivateKey.(ed25519.PrivateKey))
		return Config{Self: Peer{uint64(n), uint64(n + 10)}, Remote: Peer{uint64(3 - n), uint64(13 - n)}, Mode: Normal, MemberVersion: uint64(n), Certificate: cert, Roots: roots, ServerName: fmt.Sprintf("peer%d.test", 3-n), Registry: &Registry{},
			Verify: func(p Peer, chain []*x509.Certificate) error {
				return chain[0].VerifyHostname(fmt.Sprintf("peer%d.test", p.Node))
			},
			Classify: func(_ Peer, lane uint8, f Frame) Class {
				switch f.Kind {
				case MemberMessage:
					return Member
				case Check:
					return Progress
				default:
					return New
				}
			},
			Handle: func(_ context.Context, _ Peer, _ uint8, f Frame) ([]byte, int32) { return f.Body, 0 },
		}
	}
	return makeConfig(1), makeConfig(2)
}
func pair(t *testing.T, a, b Config) (*Association, *Association, error) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	c, d := net.Pipe()
	x, y := net.Pipe()
	t.Cleanup(func() { c.Close(); d.Close(); x.Close(); y.Close() })
	done := make(chan struct{})
	var first *Association
	var err error
	go func() {
		defer close(done)
		first, err = Open(ctx, a, c, func(context.Context) (net.Conn, error) { return x, nil })
	}()
	second, e := Open(ctx, b, d, func(context.Context) (net.Conn, error) { return y, nil })
	<-done
	if first != nil {
		t.Cleanup(func() { first.Close() })
	}
	if second != nil {
		t.Cleanup(func() { second.Close() })
	}
	return first, second, errors.Join(err, e)
}

type timedPipe struct {
	net.Conn
	timeout time.Duration
}

func (p *timedPipe) SetPeerTimeout(d time.Duration) error {
	p.timeout = d
	return nil
}

func TestPeerTimeoutScope(t *testing.T) {
	control, business := new(timedPipe), new(timedPipe)
	a := &Association{}
	a.ctx, a.cancel = context.WithCancel(t.Context())
	defer a.cancel()
	a.lanes[ControlLane] = &lane{raw: control}
	a.lanes[BusinessLane] = &lane{raw: business}
	if err := a.SetPeerTimeout(3 * time.Second); err != nil || control.timeout != 3*time.Second || business.timeout != 0 {
		t.Fatal(err, control.timeout, business.timeout)
	}
	a.recovery = true
	if err := a.SetPeerTimeout(time.Second); err != ErrDenied || control.timeout != 3*time.Second {
		t.Fatal(err, control.timeout)
	}
	a.recovery = false
	a.cancel()
	if err := a.SetPeerTimeout(time.Second); err != ErrClosed || control.timeout != 3*time.Second {
		t.Fatal(err, control.timeout)
	}
	left, right := configs(t)
	x, _, err := pair(t, left, right)
	if err != nil {
		t.Fatal(err)
	}
	if err = x.SetPeerTimeout(3 * time.Second); !errors.Is(err, errors.ErrUnsupported) || x.ctx.Err() != nil {
		t.Fatal(err)
	}
}

func TestTLSAndCredit(t *testing.T) {
	a, b := configs(t)
	b.Credits = Credits{1, 2, 2}
	started, release := make(chan struct{}), make(chan struct{})
	b.Handle = func(ctx context.Context, p Peer, id uint8, f Frame) ([]byte, int32) {
		if f.Kind == Bind {
			close(started)
			select {
			case <-ctx.Done():
			case <-release:
			}
		}
		return f.Body, 0
	}
	x, y, err := pair(t, a, b)
	if err != nil {
		t.Fatal(err)
	}
	if x.Peer() != b.Self || x.MemberVersion() != 2 || x.RecoveryOnly() {
		t.Fatal(x.Peer())
	}
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	done := make(chan error, 1)
	f := Frame{Kind: Bind, Op: Op{11, 1}, Remaining: Unlimited}
	go func() { _, e := x.Call(ctx, 1, f); done <- e }()
	select {
	case <-started:
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	if _, err := x.Call(ctx, 1, f); !errors.Is(err, ErrCredit) {
		t.Fatal(err)
	}
	// Neither reserved progress nor the other direction's independent XIDs
	// can be consumed by a blocked new operation.
	for _, a := range []*Association{x, y} {
		for _, req := range []Frame{
			{Kind: Check, SID: 1, Method: 3, Op: Op{11, 2}, Remaining: Unlimited},
			{Kind: MemberMessage, Method: 4, Body: make([]byte, 12), Remaining: Unlimited},
			{Kind: Invoke, SID: 2, Method: 3, Op: Op{11, 3}, Remaining: Unlimited, Body: []byte{1, 2, 3}},
		} {
			lane := ControlLane
			if req.Kind == Invoke {
				lane = BusinessLane
			}
			reply, err := a.Call(ctx, lane, req)
			if err != nil || reply.Status != 0 || !bytes.Equal(reply.Body, req.Body) {
				t.Fatal(err, reply)
			}
		}
	}
	close(release)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	u, v := net.Pipe()
	defer v.Close()
	if _, err := Open(ctx, a, u, nil); !errors.Is(err, ErrDuplicate) {
		t.Fatal(err)
	}
	x.lanes[2].raw.Close()
	for _, a := range []*Association{x, y} {
		select {
		case <-a.Done():
		case <-ctx.Done():
			t.Fatal("association not sealed")
		}
	}
}
func TestRecoveryAndIdentity(t *testing.T) {
	a, b := configs(t)
	a.Mode = Recovery
	a.Self.Boot = 0
	b.Remote = a.Self
	x, y, err := pair(t, a, b)
	if err != nil || !x.RecoveryOnly() || !y.RecoveryOnly() {
		t.Fatal(err)
	}
	if _, err = x.Call(t.Context(), 1, Frame{Kind: Bind, Op: Op{1, 1}}); !errors.Is(err, ErrDenied) {
		t.Fatal(err)
	}
	for i := 0; i < 4; i++ {
		a, b = configs(t)
		switch i {
		case 0:
			a.Cluster[0] = 1
		case 1:
			a.Remote.Boot++
		case 2:
			b.Verify = func(Peer, []*x509.Certificate) error { return ErrDenied }
		case 3:
			a.Time = func() time.Time { return time.Now().Add(time.Hour * 24) }
		}
		if _, _, err = pair(t, a, b); err == nil {
			t.Fatal(i)
		}
	}
}
