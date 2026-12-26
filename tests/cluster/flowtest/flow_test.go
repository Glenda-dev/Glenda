package flowtest

import (
	"context"
	"sync/atomic"
	"testing"
	"time"

	"glenda/services/management/system/node"
	"glenda/services/management/system/node/testnet"
	"glenda/services/network/portal"
)

func TestControlDuringBlockedReceive(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 18*time.Second)
	defer cancel()
	m := node.Three([16]byte{1, 8})
	certs, roots := testnet.Certificates(t, node.ManifestName(m))
	f := new(testnet.Fabric)
	var ns [4]atomic.Pointer[node.Node]
	for i := uint64(1); i <= 3; i++ {
		cfg := node.Config{Self: i, Manifest: m, Fresh: true, Disk: new(testnet.Disk), Dial: f.Conn(i), Accept: f.Conn(i), Certificate: certs[i], Roots: roots}
		Configure(&cfg, func() *portal.Association { return ns[i].Load().Association(1) }, t.Logf)
		n, e := node.Open(ctx, cfg)
		if e != nil {
			t.Fatal(e)
		}
		t.Cleanup(func() { n.Close() })
		ns[i].Store(n)
	}
	for i := 1; i <= 3; i++ {
		n := ns[i].Load()
		for n.Status().Normal != 2 {
			select {
			case <-ctx.Done():
				t.Fatal(ctx.Err())
			case <-time.After(10 * time.Millisecond):
			}
		}
		if e := n.WaitFresh(ctx); e != nil {
			t.Fatal(e)
		}
	}
	a := ns[1].Load()
	s, e := Begin(ctx, a, a.Association(3), t.Logf)
	if e != nil {
		t.Fatal(e)
	}
	if e = s.End(ctx); e != nil {
		t.Fatal(e)
	}
}
