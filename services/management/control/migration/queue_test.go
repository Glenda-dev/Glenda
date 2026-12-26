package migration

import (
	"encoding/binary"
	"glenda/services/management/control"
	"sync"
	"testing"
)

func testRegistration(k Key, i uint64) Registration {
	return Registration{Waiter{Ref{ID: id, Sub: i}, Op{Epoch: 90, Serial: i}, 1}, k, 8, 1, 100 + i}
}
func TestCompareOrder(t *testing.T) {
	k := Key{1, 0, ref, 4}
	q := NewWordQueues(10)
	if e := q.Register(k, 8); e != nil {
		t.Fatal(e)
	}
	r := testRegistration(k, 1)
	if n, e := q.Wake(Op{Epoch: 9, Serial: 1}, k, 8, 1); e != nil || n != 0 {
		t.Fatal(n, e)
	}
	if _, e := q.Begin(r); e != nil {
		t.Fatal(e)
	}
	if result, e := q.Complete(r, 0); e != nil || result != Mismatch {
		t.Fatal(result, e)
	}
	r = testRegistration(k, 2)
	if _, e := q.Begin(r); e != nil {
		t.Fatal(e)
	}
	if _, e := q.Wake(op, k, 8, 1); e != control.ErrAgain {
		t.Fatal(e)
	}
	if e := q.Register(k, 9); e != control.ErrAgain {
		t.Fatal(e)
	}
	if result, e := q.Complete(r, 1); e != nil || result != Woken {
		t.Fatal(result, e)
	}
	for range 2 {
		if n, e := q.Wake(op, k, 8, 1); e != nil || n != 1 {
			t.Fatal(n, e)
		}
		if result, e := q.Begin(r); e != nil || result != Woken {
			t.Fatal(result, e)
		}
	}
}
func TestPairAndConcurrentSettlement(t *testing.T) {
	x, y, z := Key{2, 0, ref, 4}, Key{1, 0, ref, 8}, Key{2, 0, ref, 12}
	q := NewWordQueues(20)
	for _, k := range []Key{x, y, z} {
		if e := q.Register(k, 8); e != nil {
			t.Fatal(e)
		}
	}
	for i := uint64(1); i <= 3; i++ {
		r := testRegistration(x, i)
		if _, e := q.Begin(r); e != nil {
			t.Fatal(e)
		}
		if result, e := q.Complete(r, 1); e != nil || result != Waiting {
			t.Fatal(result, e)
		}
	}
	m := machine(t, WaitFamily, peer, Hooks{HoldPair: func(op Op, v PreparePair) error { return q.HoldPair(op, v, 8) }, ApplyPair: q.ApplyPair})
	p := PreparePair{x, y, 8, 1, 2, 7, 1}
	apply(t, m, peer, req(72, p), nil)
	list, woken, ok, e := q.Select(op, 7)
	if e != nil || !ok || len(list) != 3 || woken != 1 {
		t.Fatal(list, woken, ok, e)
	}
	if _, _, e = q.Settle(list[1], Cancelled); e != control.ErrAgain {
		t.Fatal(e)
	}
	if n, e := q.Wake(Op{Epoch: 8, Serial: 2}, x, 8, 2); e != control.ErrAgain || n != 0 {
		t.Fatal(n, e)
	}
	if n, e := q.Wake(Op{Epoch: 8, Serial: 3}, z, 8, 1); e != nil || n != 0 {
		t.Fatal(n, e)
	}
	b, _ := binary.Append(nil, le, list)
	d := DecidePair{Choice{Decision: control.Commit}, 8, 1, 2, block(b)}
	reject(t, m, peer, req(73, d), b[:96])
	bad := d
	bad.Moved = 1
	bad.List = block(b[:96])
	reject(t, m, peer, req(73, bad), b[:96])
	if st := apply(t, m, peer, req(73, d), b); st.Progress != 3 {
		t.Fatal(st)
	}
	if n, e := q.Wake(Op{Epoch: 8, Serial: 2}, x, 8, 2); e != nil || n != 0 {
		t.Fatal(n, e)
	}
	if state, key, e := q.Settle(list[0], Expired); e != nil || state != Woken || key != x {
		t.Fatal(state, key, e)
	}
	for i, w := range list[1:] {
		if state, key, e := q.Settle(w, Pending); e != nil || state != []Outcome{Cancelled, Waiting}[i] || key != y {
			t.Fatal(state, key, e)
		}
	}
	var wg sync.WaitGroup
	winners := make(chan Outcome, 4)
	for _, v := range []Outcome{Cancelled, Expired, Revoked, Exited} {
		wg.Go(func() {
			s, _, e := q.Settle(list[1], v)
			if e != nil {
				t.Error(e)
			}
			winners <- s
		})
	}
	wg.Go(func() {
		if _, e := q.Wake(Op{Epoch: 8, Serial: 4}, y, 8, 2); e != nil {
			t.Error(e)
		}
	})
	wg.Wait()
	close(winners)
	final, _, e := q.Settle(list[1], Pending)
	if e != nil || final < Woken {
		t.Fatal(final, e)
	}
	for v := range winners {
		if v != final {
			t.Fatal(v, final)
		}
	}
	if state, key, e := q.Settle(list[2], Pending); e != nil || state != Woken || key != y {
		t.Fatal(state, key, e)
	}
}
func TestHoldAndRouteWait(t *testing.T) {
	held, routed := 0, 0
	m := machine(t, WaitFamily, peer, Hooks{Hold: func(Op, HoldWait) error { held++; return nil }, Route: func(Op, RouteWait) error { routed++; return nil }})
	apply(t, m, peer, req(70, HoldWait{ref, Op{Epoch: 22, Serial: 3}, peer, other, 12}), nil)
	v := RouteWait{Choice{Decision: control.Commit}, id, 12}
	reject(t, m, peer, req(71, v), nil)
	v.RunGen++
	st := apply(t, m, peer, req(71, v), nil)
	if held != 1 || routed != 1 || st.Peer != other || st.Generation != 9 || st.Phase != control.Active {
		t.Fatal(st, held, routed)
	}
}
