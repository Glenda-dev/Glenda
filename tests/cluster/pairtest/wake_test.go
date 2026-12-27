package pairtest

import (
	"encoding/binary"
	"testing"

	c "glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"glenda/services/network/portal"
)

func TestDestinationWake(t *testing.T) {
	ctx, runners := start(t, func(h *trial) {
		if h.id == 1 {
			h.wakeEpoch = h.g.Source.Boot
		}
	})
	for _, r := range runners {
		if _, err := r.setup(); err != nil {
			t.Fatal(err)
		}
	}
	a, b := runners[0].cases[0], runners[1].cases[0]
	d, q := prepare(t, a, ctx, true)
	plan := a.g.Plan
	op := a.op(77)
	wake := func() (uint32, error) { return a.d.Wake(ctx, plan.Y, plan.YGen, op, 1) }
	if _, err := wake(); err != c.ErrDenied {
		t.Fatal("unprepared wake", err)
	}
	if err := d.Invoke(q, nil); err != portal.RemoteError(-20) {
		t.Fatal(err)
	}
	if err := d.Invoke(q, nil); err != nil {
		t.Fatal(err)
	}
	if _, err := wake(); err != c.ErrAgain {
		t.Fatal("uncommitted wake", err)
	}
	list, n, ok, err := a.q.Select(q.Op, plan.Compare)
	if err != nil || !ok || n != 1 || len(list) != 4 {
		t.Fatal(n, ok, err)
	}
	raw, err := binary.Append(nil, le, list)
	if err != nil {
		t.Fatal(err)
	}
	blk, err := d.Seal(q.Op, raw)
	if err != nil {
		t.Fatal(err)
	}
	q.Method = 73
	q.Body = m.DecidePair{Choice: m.Choice{Decision: c.Commit}, YGen: plan.YGen, Woken: n, Moved: 3, List: blk}
	if err = d.Invoke(q, raw); err != portal.RemoteError(-20) {
		t.Fatal(err)
	}
	if _, err = wake(); err != c.ErrAgain {
		t.Fatal("unconfirmed wake", err)
	}
	if err = d.Invoke(q, raw); err != nil {
		t.Fatal(err)
	}
	wrong := plan.Y
	wrong.Position += 4
	for _, test := range []struct {
		link *m.PairDelivery
		key  m.Key
		gen  uint64
		id   m.Op
	}{
		{a.d, wrong, plan.YGen, op},
		{a.d, plan.X, plan.YGen, op},
		{a.d, plan.Y, plan.YGen + 1, op},
		{a.d, plan.Y, plan.YGen, q.Op},
		{a.d, plan.Y, plan.YGen, m.Op{Epoch: op.Epoch + 1, Serial: op.Serial}},
		{a.d, plan.Y, plan.YGen, a.g.Roster[0].Operation},
		{a.d, plan.Y, plan.YGen, a.g.Roster[1].Operation},
		{a.d, plan.Y, plan.YGen, m.Op{}},
		{b.d, plan.Y, plan.YGen, op},
		{runners[0].cases[1].d, plan.Y, plan.YGen, op},
	} {
		if _, err = test.link.Wake(ctx, test.key, test.gen, test.id, 1); err != c.ErrDenied {
			t.Fatal("wrong wake scope", err)
		}
	}
	for range 2 {
		if n, err := wake(); err != nil || n != 1 {
			t.Fatal(n, err)
		}
	}
	if _, err = a.d.Wake(ctx, plan.Y, plan.YGen, op, 2); err != portal.RemoteError(-5) {
		t.Fatal("changed count", err)
	}
	if value, _, err := a.d.Settle(ctx, a.q, a.g.Roster[1], m.Pending); err != nil || value != m.Woken {
		t.Fatal(value, err)
	}
	if key, pos, err := b.q.Position(list[2]); err != nil || key != plan.Y || pos != 1 {
		t.Fatal("second waiter consumed", pos, err)
	}
	if n, err := a.d.Wake(ctx, plan.Y, plan.YGen, a.op(78), 5); err != nil || n != 2 {
		t.Fatal(n, err)
	}
}
