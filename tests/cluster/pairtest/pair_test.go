package pairtest

import (
	"context"
	"encoding/binary"
	c "glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"glenda/services/network/portal"
	"testing"
	"time"

	"glenda/services/management/system/node"
	"glenda/services/management/system/node/testnet"
)

func start(t *testing.T, inject func(*trial)) (context.Context, []*Runner) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 18*time.Second)
	t.Cleanup(cancel)
	manifest := node.Three([16]byte{1, 7})
	certs, roots := testnet.Certificates(t, node.ManifestName(manifest))
	f := new(testnet.Fabric)
	var runners []*Runner
	for id := uint64(1); id <= 3; id++ {
		r := New(id, 0, t.Logf)
		r.inject = inject
		n, e := node.Open(ctx, node.Config{Self: id, Manifest: manifest, Fresh: true, Disk: new(testnet.Disk), Dial: f.Conn(id), Accept: f.Conn(id), Certificate: certs[id], Roots: roots, Business: r.Config()})
		if e != nil {
			t.Fatal(e)
		}
		t.Cleanup(func() { n.Close() })
		r.Attach(n)
		runners = append(runners, r)
	}
	for _, r := range runners {
		for r.n.Load().Status().Normal != 2 {
			select {
			case <-ctx.Done():
				t.Fatal(ctx.Err())
			case <-time.After(20 * time.Millisecond):
			}
		}
		if err := r.n.Load().WaitFresh(ctx); err != nil {
			t.Fatal(err)
		}
	}
	return ctx, runners
}
func TestPairOverPortal(t *testing.T) {
	ctx, runners := start(t, nil)
	for _, r := range runners {
		if err := r.Run(ctx); err != nil {
			t.Fatal(r.self, err)
		}
	}
}

func prepare(t *testing.T, h *trial, ctx context.Context, fill bool) (*m.PairDriver, m.Request) {
	t.Helper()
	if fill {
		for _, r := range h.g.Roster {
			if _, err := h.q.Begin(r); err != nil {
				t.Fatal(err)
			}
			if st, err := h.q.Complete(r, r.Expected); err != nil || st != m.Waiting {
				t.Fatal(st, err)
			}
		}
	}
	d := h.s.Driver(ctx)
	req := m.Request{Method: 72, Op: h.g.Operation, Object: h.g.Plan.X.Base, Expected: h.g.XGeneration, Body: h.g.Plan}
	return d, req
}

func TestWithdrawRefusedPair(t *testing.T) {
	ctx, runners := start(t, nil)
	for _, r := range runners {
		if _, e := r.setup(); e != nil {
			t.Fatal(e)
		}
	}
	// When Y rejects a stale destination generation, X can withdraw
	// the first reservation, but must not publish a decision at Y.
	a, b := runners[0].cases[0], runners[1].cases[0]
	if err := b.q.Register(b.g.Plan.Y, b.g.Plan.YGen+1); err != nil {
		t.Fatal(err)
	}
	d, q := prepare(t, a, ctx, true)
	changed := q
	changed.Expected++
	if err := d.Invoke(changed, nil); err != c.ErrDenied {
		t.Fatal(err)
	}
	for range 2 {
		if err := d.Invoke(q, nil); err != c.ErrDenied {
			t.Fatal(err)
		}
	}
	if st, err := a.s.Inspect(); err != nil || st.Phase != c.Aborted {
		t.Fatal(st, err)
	}
	if _, err := b.s.Inspect(); err != c.ErrAgain {
		t.Fatal(err)
	}
	if n, err := a.q.Wake(a.op(88), a.g.Plan.X, 8, 4); n != 4 || err != nil {
		t.Fatal(n, err)
	}
	// In the reverse order, the first 72 reply was lost after Y
	// prepared. Replaying it must precede the refusal at X and 8 at Y.
	a, b = runners[0].cases[1], runners[2].cases[0]
	d, q = prepare(t, a, ctx, false)
	if err := d.Invoke(q, nil); err != portal.RemoteError(-20) {
		t.Fatal(err)
	}
	if err := d.Invoke(q, nil); err != c.ErrDenied {
		t.Fatal(err)
	}
	if st, err := d.Query(); err != nil || st.Phase != c.Aborted {
		t.Fatal(st, err)
	}
	if err := b.q.Register(b.g.Plan.Y, 10); err != nil {
		t.Fatal(err)
	}
	for _, r := range a.g.Roster {
		if _, _, err := b.q.Settle(r.Waiter, m.Pending); err != c.ErrDenied {
			t.Fatal(err)
		}
	}
}

func TestConflictingTargetRoster(t *testing.T) {
	ctx, runners := start(t, func(h *trial) {
		if h.me.Node == 2 {
			h.g.Roster[1], h.g.Roster[2] = h.g.Roster[2], h.g.Roster[1]
		}
	})
	for _, r := range runners {
		if _, e := r.setup(); e != nil {
			t.Fatal(e)
		}
	}
	a, b := runners[0].cases[0], runners[1].cases[0]
	d, q := prepare(t, a, ctx, true)
	if err := d.Invoke(q, nil); err != portal.RemoteError(-20) {
		t.Fatal(err)
	}
	if err := d.Invoke(q, nil); err != nil {
		t.Fatal(err)
	}
	list, _, ok, e := a.q.Select(a.g.Operation, 42)
	if e != nil || !ok {
		t.Fatal(ok, e)
	}
	block, e := binary.Append(nil, le, list)
	if e != nil {
		t.Fatal(e)
	}
	if _, e = d.Seal(q.Op, block); e != portal.RemoteError(-20) {
		t.Fatal(e)
	}
	if _, e = d.Seal(q.Op, block); e != c.ErrDenied {
		t.Fatal(e)
	}
	for _, r := range []*trial{a, b} {
		st, e := r.s.Inspect()
		if e != nil || st.Phase != c.Aborted || st.Progress != 0 {
			t.Fatal(st, e)
		}
	}
	if n, e := a.q.Wake(a.op(88), a.g.Plan.X, 8, 4); e != nil || n != 4 {
		t.Fatal(n, e)
	}
	if n, e := b.q.Wake(b.op(88), b.g.Plan.Y, 9, 4); e != nil || n != 0 {
		t.Fatal(n, e)
	}
}
