package node

import (
	"context"
	"crypto/x509"
	"glenda/services/management/control"
	"glenda/services/management/system/node/testnet"
	"glenda/services/network/portal"
	"testing"
	"time"
)

func TestThreeTLS(t *testing.T) {
	certs, roots := testnet.Certificates(t, ManifestName(Three([16]byte{1})))
	f := new(testnet.Fabric)
	var nodes [4]*Node
	var drives [4]testnet.Disk
	var prior [4]uint64
	dir := control.Directory{Verify: func(p control.Peer, q control.Request) bool { return p.Node == 1 }}
	business := portal.Config{
		Classify: func(_ portal.Peer, l uint8, x portal.Frame) portal.Class {
			if x.Kind == portal.Control {
				return portal.Progress
			}
			return portal.Deny
		},
		Command: func(_ context.Context, p portal.Peer, _ uint8, x portal.Frame) ([]byte, int32) {
			b, err := control.Dispatch(&dir, control.Peer(p), x.Method, control.Op(x.Op), x.Body)
			if err != nil {
				return nil, -5
			}
			return b, 0
		},
	}
	start := func(fresh bool) {
		for id := uint64(1); id <= 3; id++ {
			n, err := Open(t.Context(), Config{Self: id, Manifest: Three([16]byte{1}), Fresh: fresh, Disk: &drives[id], Dial: f.Conn(id), Accept: f.Conn(id), Certificate: certs[id], Roots: roots, Business: business, Logf: t.Logf})
			if err != nil {
				t.Fatal(err)
			}
			nodes[id] = n
		}
	}
	closeNodes := func() {
		for _, n := range nodes[1:] {
			if n != nil {
				n.Close()
			}
		}
	}
	defer closeNodes()
	wait := func() {
		stop := time.Now().Add(12 * time.Second)
		for time.Now().Before(stop) {
			ready := true
			for _, n := range nodes[1:] {
				s := n.Status()
				if !s.Valid || s.Normal != 2 {
					ready = false
				}
			}
			if ready {
				return
			}
			time.Sleep(50 * time.Millisecond)
		}
		for _, n := range nodes[1:] {
			t.Log(n.Status())
		}
		t.Fatal("failed to establish three ordinary associations")
	}
	start(true)
	wait()
	for i, n := range nodes[1:] {
		prior[i+1] = n.Status().Boot
	}
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	q := control.Request{Method: 2, Op: control.Op{Epoch: prior[1], Serial: 1}, Object: control.Ref{ID: control.ID{Issuer: prior[1], Serial: 32}}, Expected: 1, Owner: control.Peer{Node: 1, Boot: prior[1]}, OwnerGen: 1}
	_, err := nodes[1].Control(ctx, 2, q)
	cancel()
	if err != nil {
		t.Fatal(err)
	}
	closeNodes()
	start(false)
	wait()
	for i, n := range nodes[1:] {
		if n.Status().Boot <= prior[i+1] {
			t.Fatal("stale boot")
		}
	}
	f.Cut(true)
	time.Sleep(3300 * time.Millisecond)
	for _, n := range nodes[1:] {
		if n.Status().Valid {
			t.Fatal("stale majority confirmation")
		}
	}
	f.Cut(false)
	wait()
}

func TestManifestCertificate(t *testing.T) {
	certs, _ := testnet.Certificates(t, ManifestName(Three([16]byte{1})))
	m := Three([16]byte{1})
	if ok, err := verifyManifest(m, certs[1].Leaf, true); !ok || err != nil {
		t.Fatal(err)
	}
	m.Members[0].Address = "wrong"
	if _, err := verifyManifest(m, certs[1].Leaf, false); err == nil {
		t.Fatal("rebound config")
	}
	if _, err := verifyManifest(m, &x509.Certificate{}, true); err == nil {
		t.Fatal("unsigned config")
	}
}
