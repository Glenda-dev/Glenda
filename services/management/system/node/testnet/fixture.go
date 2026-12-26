// Package testnet provides an isolated in-process transport for service tests.
// No votes, application results or persistence are proxied for a guest.
package testnet

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"fmt"
	"math/big"
	"net"
	"slices"
	"sync"

	"time"
)

type Disk struct{ data []byte }

func (d *Disk) Load() ([]byte, error) { return slices.Clone(d.data), nil }
func (d *Disk) Save(b []byte) error   { d.data = slices.Clone(b); return nil }

func Certificates(t interface{ Fatal(...any) }, manifest string) ([4]tls.Certificate, *x509.CertPool) {
	now := time.Now()
	issue := func(id int, ca *x509.Certificate, key ed25519.PrivateKey) tls.Certificate {
		pub, priv, err := ed25519.GenerateKey(rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		cert := &x509.Certificate{SerialNumber: big.NewInt(int64(id + 1)), DNSNames: []string{fmt.Sprintf("node%d.glenda.test", id)}, NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour), KeyUsage: x509.KeyUsageDigitalSignature}
		if ca != nil {
			cert.DNSNames = append(cert.DNSNames, manifest)
		}
		if ca == nil {
			cert.BasicConstraintsValid = true
			cert.IsCA = true
			cert.KeyUsage |= x509.KeyUsageCertSign
			ca = cert
			key = priv
		}
		b, err := x509.CreateCertificate(rand.Reader, cert, ca, pub, key)
		if err != nil {
			t.Fatal(err)
		}
		leaf, err := x509.ParseCertificate(b)
		if err != nil {
			t.Fatal(err)
		}
		return tls.Certificate{Certificate: [][]byte{b}, PrivateKey: priv, Leaf: leaf}
	}
	var certs [4]tls.Certificate
	ca := issue(0, nil, nil)
	pool := x509.NewCertPool()
	pool.AddCert(ca.Leaf)
	for i := 1; i <= 3; i++ {
		certs[i] = issue(i, ca.Leaf, ca.PrivateKey.(ed25519.PrivateKey))
	}
	return certs, pool
}

type Fabric struct {
	mu    sync.Mutex
	off   bool
	all   []net.Conn
	lanes [4][4][3]chan net.Conn
}

func (f *Fabric) Cut(off bool) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.off = off
	if off {
		for _, c := range f.all {
			c.Close()
		}
	}
}
func (f *Fabric) Conn(from uint64) func(context.Context, uint64, uint8) (net.Conn, error) {
	return func(ctx context.Context, to uint64, lane uint8) (net.Conn, error) {
		f.mu.Lock()
		if f.off {
			f.mu.Unlock()
			return nil, net.ErrClosed
		}
		ch := &f.lanes[min(from, to)][max(from, to)][lane]
		if *ch == nil {
			*ch = make(chan net.Conn)
		}
		q := *ch
		f.mu.Unlock()
		if from < to {
			x, y := net.Pipe()
			f.mu.Lock()
			f.all = append(f.all, x, y)
			f.mu.Unlock()
			select {
			case <-ctx.Done():
				x.Close()
				y.Close()
				return nil, ctx.Err()
			case q <- y:
				return x, nil
			}
		}
		select {
		case <-ctx.Done():
			return nil, ctx.Err()
		case y := <-q:
			return y, nil
		}
	}
}
