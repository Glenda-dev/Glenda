//go:build linux

package rnic

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"math/big"
	"net"
	"os"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
	"unsafe"

	"glenda/services/network/portal"
)

func TestBAR(t *testing.T) {
	if _, err := New(make([]byte, Size), 1); err == nil {
		t.Fatal("uninitialized BAR")
	}
	if _, err := New(nil, 1); err == nil {
		t.Fatal("missing BAR")
	}
}

// This is a host-side integration test of the guest adapter with actual
// RXE devices. It does not boot a Glenda cluster or serve application traffic.
func TestFabric(t *testing.T) {
	path := os.Getenv("GLENDA_RNIC_WINDOWS")
	if path == "" {
		t.Skip("requires isolated tests/cluster/rnic Fabric")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var windows map[int]struct {
		Path   string
		Offset int64
		Size   int
	}
	if err = json.Unmarshal(raw, &windows); err != nil {
		t.Fatal(err)
	}
	roots := x509.NewCertPool()
	var certs [4]tls.Certificate
	var dev [4]*Device
	for n := 1; n <= 3; n++ {
		w := windows[n]
		if w.Size != Size || w.Offset%Size != 0 {
			t.Fatal("unexpected mapping")
		}
		file, e := os.OpenFile(w.Path, os.O_RDWR, 0)
		if e != nil {
			t.Fatal(e)
		}
		bar, e := syscall.Mmap(int(file.Fd()), w.Offset, Size, syscall.PROT_READ|syscall.PROT_WRITE, syscall.MAP_SHARED)
		file.Close()
		if e != nil {
			t.Fatal(e)
		}
		dev[n], e = New(bar, uint64(n))
		if e != nil {
			t.Fatal(e)
		}
		// Keep maps until test process exit so a disconnected receiver cannot
		// dereference unmapped memory during asynchronous teardown.
		pub, priv, e := ed25519.GenerateKey(rand.Reader)
		if e != nil {
			t.Fatal(e)
		}
		cert := &x509.Certificate{SerialNumber: big.NewInt(int64(n)), DNSNames: []string{fmt.Sprintf("node%d.test", n)}, NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(time.Hour)}
		der, e := x509.CreateCertificate(rand.Reader, cert, cert, pub, priv)
		if e != nil {
			t.Fatal(e)
		}
		leaf, e := x509.ParseCertificate(der)
		if e != nil {
			t.Fatal(e)
		}
		roots.AddCert(leaf)
		certs[n] = tls.Certificate{Certificate: [][]byte{der}, PrivateKey: priv, Leaf: leaf}
	}
	config := func(n, m int) portal.Config {
		return portal.Config{Self: portal.Peer{Node: uint64(n), Boot: uint64(n + 30)}, Remote: portal.Peer{Node: uint64(m), Boot: uint64(m + 30)}, Mode: portal.Normal, Profile: 1, RCDevice: dev[n], Roots: roots, Certificate: certs[n], ServerName: fmt.Sprintf("node%d.test", m),
			Verify: func(peer portal.Peer, chain []*x509.Certificate) error {
				if peer.Node != uint64(m) || !chain[0].Equal(certs[m].Leaf) {
					return portal.ErrDenied
				}
				return nil
			},
			Classify: func(_ portal.Peer, id uint8, f portal.Frame) portal.Class {
				if f.Kind == portal.MemberMessage {
					return portal.Member
				}
				if f.Kind == portal.Bulk && id == portal.BusinessLane {
					return portal.New
				}
				return portal.Deny
			},
			Authorize: func(_ portal.Peer, f portal.Frame, r portal.Transfer) bool {
				return f.SID == 55 && r.Purpose == 1 && r.Bytes == 65536
			},
			Command: func(_ context.Context, _ portal.Peer, _ uint8, f portal.Frame) ([]byte, int32) { return f.Body, 0 },
		}
	}
	ctx, cancel := context.WithTimeout(t.Context(), 90*time.Second)
	defer cancel()
	for i := 1; i <= 3; i++ {
		for j := i + 1; j <= 3; j++ {
			t.Log("opening", i, j)
			c, d := net.Pipe()
			x, y := net.Pipe()
			done := make(chan struct{})
			var a *portal.Association
			var e error
			go func() {
				defer close(done)
				a, e = portal.Open(ctx, config(i, j), c, func(context.Context) (net.Conn, error) { return x, nil })
			}()
			b, err := portal.Open(ctx, config(j, i), d, func(context.Context) (net.Conn, error) { return y, nil })
			<-done
			if err != nil || e != nil {
				t.Fatal(e, err)
			}
			for direction := 0; direction < 2; direction++ {
				msg := []byte("authenticated member echo")
				reply, e := a.Command(ctx, portal.Frame{Kind: portal.MemberMessage, Method: 1, Body: msg, Remaining: portal.Unlimited})
				if e != nil || reply.Status != 0 || !bytes.Equal(msg, reply.Body) {
					t.Fatal(e, reply)
				}
				for mode := uint16(1); mode <= 3; mode++ {
					t.Log("transfer", a.Peer(), mode)
					data := bytes.Repeat([]byte{byte(mode), byte(i), byte(direction), byte(j)}, 16384)
					parent := portal.Frame{SID: 55, Op: portal.Op{Epoch: 11, Serial: uint64(mode)}, Remaining: portal.Unlimited}
					req := portal.Transfer{Purpose: 1, Mode: mode, Bytes: uint64(len(data)), Context: portal.ID{Issuer: 34, Serial: 1}}
					send := a.Direct
					if mode == 1 {
						send = a.Copy
					}
					token, e := send(ctx, parent, req, data)
					if e != nil {
						t.Fatal(e)
					}
					result, e := b.Take(token, parent, req)
					if e != nil || !bytes.Equal(data, result) {
						t.Fatal("sealed content", e, len(result))
					}
					if e = b.Finish(token); e != nil {
						t.Fatal(e)
					}
					if _, e = b.Take(token, parent, req); !errors.Is(e, portal.ErrDenied) {
						t.Fatal("duplicate take")
					}
					if e = a.Release(ctx, parent, portal.BusinessLane, token); e != nil {
						t.Fatal(e)
					}
				}
				a, b = b, a
			}
			for _, n := range []int{i, j} {
				m := i + j - n
				base := 0x1000 + ((m-1)*2+1)*4096
				w := (*[20]uint64)(unsafe.Pointer(&dev[n].bar[base]))
				for k := 16; k < 20; k++ {
					if atomic.LoadUint64(&w[k]) == 0 {
						t.Fatal("no device evidence", n, m, k)
					}
				}
				t.Logf("RNIC %d -> %d counters %v", n, m, w[16:])
			}
			a.Close()
			b.Close()
		}
	}
}
