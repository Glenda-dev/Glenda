package migration

import (
	"encoding/binary"
	"testing"

	"glenda/services/management/control"
)

func splitFixture(t *testing.T) (*WordQueues, *WordQueues, PreparePair, []Registration) {
	t.Helper()
	x, y := Key{Scope: 2, Base: ref, Position: 8}, Key{Scope: 2, Base: ref, Position: 4}
	p := PreparePair{X: x, Y: y, YGen: 9, Wake: 1, Move: 2, Compare: 42, Flags: 1}
	a, b := NewWordQueues(10), NewWordQueues(10)
	if a.Register(x, 8) != nil || b.Register(y, 9) != nil || FirstKey(p) != y {
		t.Fatal("order")
	}
	r := []Registration{testRegistration(x, 1), testRegistration(x, 2), testRegistration(x, 3)}
	for _, v := range r {
		if _, err := a.Begin(v); err != nil {
			t.Fatal(err)
		}
		if s, err := a.Complete(v, 1); s != Waiting || err != nil {
			t.Fatal(s, err)
		}
	}
	return a, b, p, r
}

func TestSplitPair(t *testing.T) {
	a, b, p, r := splitFixture(t)
	for range 2 {
		if err := b.HoldSplit(op, p, 8, true, r); err != nil {
			t.Fatal(err)
		}
		if err := a.HoldSplit(op, p, 8, false, r); err != nil {
			t.Fatal(err)
		}
	}
	wrong := append([]Registration(nil), r...)
	wrong[0].Deadline++
	if b.HoldSplit(op, p, 8, true, wrong) != control.ErrDenied {
		t.Fatal("mutated repeat")
	}
	list, woken, ok, e := a.Select(op, 42)
	if e != nil || !ok || woken != 1 || len(list) != 3 {
		t.Fatal(woken, ok, e)
	}
	body, e := binary.Append(nil, le, list)
	if e != nil {
		t.Fatal(e)
	}
	d := DecidePair{Choice: Choice{Decision: control.Commit}, YGen: 9, Woken: woken, Moved: 2, List: block(body)}
	if _, _, _, e = b.Select(op, 42); e != control.ErrDenied {
		t.Fatal("Y decided")
	}
	if _, _, e = b.Settle(list[1], Cancelled); e != control.ErrAgain {
		t.Fatal(e)
	}
	if _, _, e = b.Settle(list[2], Expired); e != control.ErrAgain {
		t.Fatal(e)
	}
	if _, _, e = b.Position(list[2]); e != control.ErrAgain {
		t.Fatal(e)
	}
	yWake := Op{Epoch: 91, Serial: 44}
	xWake := Op{Epoch: 91, Serial: 45}
	if _, e = b.Wake(yWake, p.Y, 9, 3); e != control.ErrAgain {
		t.Fatal(e)
	}
	if a.ConfirmSplit(op, d) != control.ErrDenied {
		t.Fatal("early receipt")
	}
	if e = a.DecideSplit(op, d, list); e != nil {
		t.Fatal(e)
	}
	if o, k, e := a.Settle(list[1], Revoked); o != Pending || k != p.Y || e != control.ErrAgain {
		t.Fatal(o, k, e)
	}
	if _, _, e = a.Position(list[1]); e != control.ErrAgain {
		t.Fatal(e)
	}
	if _, e = a.Wake(xWake, p.X, 8, 3); e != control.ErrAgain {
		t.Fatal(e)
	}
	alternate := d
	alternate.List.Token.Generation++
	for _, decision := range []DecidePair{d, alternate} {
		if e = b.DecideSplit(op, decision, list); e != nil {
			t.Fatal(e)
		}
		if e = a.DecideSplit(op, decision, list); e != nil {
			t.Fatal(e)
		}
	}
	if _, e = a.Wake(xWake, p.X, 8, 3); e != control.ErrAgain {
		t.Fatal("lost receipt thawed X")
	}
	for range 2 {
		if e = a.ConfirmSplit(op, d); e != nil {
			t.Fatal(e)
		}
	}
	if n, e := a.Wake(xWake, p.X, 8, 3); n != 0 || e != nil {
		t.Fatal(n, e)
	}
	if n, e := b.Wake(yWake, p.Y, 9, 3); n != 0 || e != nil {
		t.Fatal(n, e)
	}
	if final, key, e := a.Settle(list[0], Pending); final != Woken || key != p.X || e != nil {
		t.Fatal(final, key, e)
	}
	for i, want := range []Outcome{Cancelled, Expired} {
		result, key, e := b.Settle(list[i+1], Exited)
		if key != p.Y || e != nil || result != want {
			t.Fatal(key, result, e)
		}
	}
}

func TestSplitAbortAndCapacity(t *testing.T) {
	a, b, p, r := splitFixture(t)
	small := NewWordQueues(1)
	if small.Register(p.Y, 9) != nil || small.HoldSplit(op, p, 8, true, r) != control.ErrAgain {
		t.Fatal("overcommitted")
	}
	if small.Register(p.Y, 10) != nil {
		t.Fatal("rejection fenced Y")
	}
	if a.HoldSplit(op, p, 8, false, r[:2]) != control.ErrDenied {
		t.Fatal("accepted short roster")
	}
	if b.HoldSplit(op, p, 8, true, r) != nil || a.HoldSplit(op, p, 8, false, r) != nil {
		t.Fatal("hold")
	}
	if _, _, match, err := a.Select(op, 41); err != nil || match {
		t.Fatal(err, match)
	}
	wake := Op{Epoch: 91, Serial: 42}
	if _, err := a.Wake(wake, p.X, 8, 1); err != control.ErrAgain {
		t.Fatal(err)
	}
	d := DecidePair{Choice: Choice{Decision: control.Abort}, YGen: 9}
	if a.DecideSplit(op, d, nil) != nil || b.DecideSplit(op, d, nil) != nil || a.ConfirmSplit(op, d) != nil {
		t.Fatal("abort")
	}
	if n, err := a.Wake(wake, p.X, 8, 1); n != 1 || err != nil {
		t.Fatal(n, err)
	}
	if _, _, err := b.Settle(r[1].Waiter, Pending); err != control.ErrDenied {
		t.Fatal("reserved after abort")
	}
	if k, n, err := a.Position(r[1].Waiter); err != nil || k != p.X || n != 1 {
		t.Fatal(k, n, err)
	}
}

func TestSplitCancelPrecedesWakeOnAbort(t *testing.T) {
	a, _, plan, roster := splitFixture(t)
	if err := a.HoldSplit(op, plan, 8, false, roster); err != nil {
		t.Fatal(err)
	}
	if _, _, err := a.Settle(roster[1].Waiter, Cancelled); err != control.ErrAgain {
		t.Fatal(err)
	}
	wake := Op{Epoch: 91, Serial: 200}
	if _, err := a.Wake(wake, plan.X, 8, 3); err != control.ErrAgain {
		t.Fatal(err)
	}
	d := DecidePair{Choice: Choice{Decision: control.Abort}, YGen: 9}
	if err := a.DecideSplit(op, d, nil); err != nil {
		t.Fatal(err)
	}
	if err := a.ConfirmSplit(op, d); err != nil {
		t.Fatal(err)
	}
	if n, err := a.Wake(wake, plan.X, 8, 3); err != nil || n != 2 {
		t.Fatal(n, err)
	}
	if out, _, err := a.Settle(roster[1].Waiter, Expired); err != nil || out != Cancelled {
		t.Fatal(out, err)
	}
}
