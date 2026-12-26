package asyncfile

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"errors"
	"glenda/services/management/control"
	"glenda/services/management/control/migration"
	"glenda/services/network/portal"
	"io"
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

type ram []byte

func (r ram) Read(off uint64, dst []byte) error {
	if copy(dst, r[off:]) != len(dst) {
		return io.ErrShortBuffer
	}
	return nil
}
func (r ram) Write(off uint64, src []byte) error {
	if copy(r[off:], src) != len(src) {
		return io.ErrShortBuffer
	}
	return nil
}

type portDisk struct{ b []byte }

func (d *portDisk) Load() ([]byte, error) { return bytes.Clone(d.b), nil }
func (d *portDisk) Save(b []byte) error   { d.b = bytes.Clone(b); return nil }
func TestExchange(t *testing.T) {
	for _, trial := range []string{"single", "queued", "claim"} {
		t.Run(trial, func(t *testing.T) { exchange(t, trial) })
	}
}
func exchange(t *testing.T, trial string) {
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	data := make([]byte, 20480)
	for i := range data {
		data[i] = byte(i % 251)
	}
	opens, revoke := atomic.Int32{}, atomic.Int32{}
	a, err := New(Config{Local: 1, Provider: 2, PID: 2, Epoch: 12, Faults: true, Revoke: func(_ context.Context, h, c uint64) error {
		if h != 43 || c != 1 {
			return portal.ErrDenied
		}
		revoke.Add(1)
		return nil
	}})
	if err != nil {
		t.Fatal(err)
	}
	b, err := New(Config{Local: 2, Provider: 2, PID: 2, Epoch: 12, Open: func(_ context.Context, path string) (io.ReaderAt, error) {
		if path != "/input" {
			return nil, portal.ErrDenied
		}
		opens.Add(1)
		return bytes.NewReader(data), nil
	}})
	if err != nil {
		t.Fatal(err)
	}
	hand := func(e *Endpoint) *Handoff {
		h, err := e.NewHandoff(HandoffConfig{Disk: &portDisk{}, Cluster: [16]byte{1}, Admit: func() bool { return true }, Faults: true})
		if err != nil {
			t.Fatal(err)
		}
		return h
	}
	ha, hb := hand(a), hand(b)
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
	cfg := func(e *Endpoint, n, m uint64) portal.Config {
		c := e.Configure(portal.Config{Self: portal.Peer{Node: n, Boot: n + 10}, Remote: portal.Peer{Node: m, Boot: m + 10}, Mode: portal.Normal, ServerName: "native.test", Certificate: certs[n], Roots: roots, Verify: func(p portal.Peer, chain []*x509.Certificate) error {
			if p.Node != m || !chain[0].Equal(certs[m].Leaf) {
				return errors.New("unexpected peer")
			}
			return nil
		}})
		if n == 1 {
			return ha.Configure(c)
		}
		return hb.Configure(c)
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
	defer la.Close()
	defer lb.Close()
	a.Attach(testNetwork{la})
	b.Attach(testNetwork{lb})
	mem := ram(bytes.Repeat([]byte{0xa5}, 4096+65536))
	copy(mem, "/input")
	serving := a
	seq := uint64(0)
	call := func(m uint32, status int64, business uint64, v ...uint64) Reply {
		t.Helper()
		var raw []byte
		for _, w := range v {
			raw = le.AppendUint64(raw, w)
		}
		if v[0] == 42 {
			raw = raw[:44]
			le.PutUint64(raw[28:], 7)
		}
		seq++
		r, e := serving.Handle(ctx, Request{2, 2, seq, m, raw}, mem)
		if e != nil || r.Status != status || r.Business != business {
			t.Fatalf("method=%d input=%v result=%+v error=%v", m, v, r, e)
		}
		return r
	}
	if call(1, 0, 0, 42, 12, 1, 6, 0, 0).Value != 45 {
		t.Fatal("no file")
	}
	call(1, -20, 0, 45, 12, 2, 7, 43, 0, 4096, 65536)
	a.mu.Lock()
	ready := a.owner.ready
	a.mu.Unlock()
	select {
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	case <-ready:
	}
	if !bytes.Equal(mem[4096:4096+len(data)], data) {
		t.Fatal("read not visible before query")
	}
	for ctx.Err() == nil && call(7, 0, 0, 43, 12, 2).Value != 3 {
	}
	if ctx.Err() != nil {
		t.Fatal(ctx.Err())
	}
	call(1, -20, 0, 43, 12, 3, 0, 0, 48)
	first := call(1, 0, 0, 43, 12, 3, 0, 0, 48)
	if len(first.Payload) != 64 || le.Uint64(first.Payload[48:]) != 20480 || le.Uint32(first.Payload[40:]) != 1 {
		t.Fatal(first)
	}
	claim := le.Uint64(first.Payload)
	call(1, 0, 9, 45, 12, 4, 7, 43, 0, 4096, 65536)
	call(3, -14, 0, 43, claim)
	var pending Reply
	if trial != "single" {
		call(5, 0, 0, 45, 12, 7)
		if trial == "claim" {
			pending = call(1, 0, 0, 44, 12, 5, 0, 0, 48)
		}
		plan := migration.Plan{From: control.Peer(la.Self()), To: control.Peer(lb.Self()), Thread: control.Ref{ID: control.ID{Issuer: 11, Serial: 7}, Sub: 2}, Operation: control.Op{Epoch: 11, Serial: 1 << 58}, ID: control.ID{Issuer: 4, Serial: 1}}
		together := func(step func(*Handoff, context.Context, migration.Plan) error) {
			ch := make(chan error, 2)
			go func() { ch <- step(ha, ctx, plan) }()
			go func() { ch <- step(hb, ctx, plan) }()
			for range 2 {
				if e := <-ch; e != nil {
					t.Error(e)
					cancel()
				}
			}
			if t.Failed() {
				t.FailNow()
			}
		}
		together((*Handoff).PrepareMove)
		call(1, -5, 0, 44, 12, 5, 0, 0, 48)
		serving = b
		call(1, -5, 0, 44, 12, 5, 0, 0, 48)
		together((*Handoff).CommitMove)
		for _, method := range []int{20, 21, 22, 23, 24, 70, 71} {
			if !ha.lost[method].Load() && !hb.lost[method].Load() {
				t.Fatal("lost receipt not exercised", method)
			}
		}
		if ha.active.Serving(1) || !hb.active.Serving(2) {
			t.Fatal("incorrect owner")
		}
		bad := bytes.Clone(hb.staged)
		bad[len(bad)-1] ^= 1
		if _, ok := hb.decode(bad); ok {
			t.Fatal("tampered state")
		}
	}
	next := call(1, 0, 0, 44, 12, 5, 0, 0, 48)
	if trial == "claim" && !bytes.Equal(pending.Payload, next.Payload) {
		t.Fatal("different replayed batch")
	}
	if len(next.Payload) != 64 || le.Uint64(next.Payload) == claim || le.Uint32(next.Payload[40:]) != 0x10001 {
		t.Fatal(next)
	}
	call(3, -14, 0, 43, claim)
	call(3, 0, 0, 44, le.Uint64(next.Payload))
	call(3, 0, 0, 44, le.Uint64(next.Payload))
	call(1, 0, 7, 44, 12, 6, 0, 0, 48)
	if trial == "single" {
		call(5, 0, 0, 45, 12, 7)
	}
	if !bytes.Equal(mem[4096:4096+len(data)], data) || !bytes.Equal(mem[4096+len(data):], bytes.Repeat([]byte{0xa5}, 65536-len(data))) || opens.Load() != 1 || revoke.Load() != 1 {
		t.Fatal("incorrect result or duplicate effects")
	}
}
