//go:build glenda

package main

import (
	"context"
	"errors"
	"fmt"

	c "glenda/services/management/control"
	"glenda/services/network/portal"
)

// Five independent fixtures occupy slots 20..24 on each node's own disk.
// Each fixture stops at its cut until a simultaneous three-machine reboot.
// A and B own logical shares, and C owns two physical last units.
const budgetStart uint64 = 4096
const gib uint64 = 1 << 30

type interruptedBudget struct {
	shares   [3]*c.Domain
	charges  [2]*c.Domain
	physical [2]*c.Provider
	backing  [2][1]byte
}

type lastUnit struct {
	x *controlCuts
	i int
}

func (u lastUnit) Available(p c.Peer, q c.Request) bool {
	x := u.x
	if p != x.peers[1] || x.interrupted.backing[u.i][0] != 0 {
		return false
	}
	for j := range 2 {
		v := x.reserveUnit(u.i, j)
		if q.Op == v.Op && q.Amount == v.Amount && q.Unit == v.Unit && q.Plan == v.Plan && q.Target == v.Target && q.Object == v.Object {
			return true
		}
	}
	return false
}
func (lastUnit) Permit(c.Peer, c.Request) bool          { return false }
func (lastUnit) UnusedOrStopped(c.Peer, c.Request) bool { return false }

func (x *controlCuts) openInterruptedBudget() error {
	b := &x.interrupted
	if x.self != 3 {
		for i := range b.shares {
			l, e := x.local(20+uint64(i), x.resume)
			if e != nil {
				return e
			}
			b.shares[i], e = c.OpenDomain(l, cutRef(600+uint64(i)), 1, [4]uint64{64 * gib}, [4]uint64{32 * gib})
			if e != nil {
				return e
			}
		}
	}
	if x.self != 2 {
		for i := range b.physical {
			l, e := x.local(23+uint64(i), x.resume)
			if e != nil {
				return e
			}
			if x.self == 1 {
				b.charges[i], e = c.OpenDomain(l, cutRef(620+uint64(i)), 1, [4]uint64{2}, [4]uint64{2})
			} else {
				b.physical[i], e = c.OpenProvider(l, cutRef(610+uint64(i)), 1, [4]uint64{1}, lastUnit{x, i})
			}
			if e != nil {
				return e
			}
		}
	}
	return nil
}
func (x *controlCuts) share(i int) c.Request {
	return c.Request{Method: 10, Op: x.op(budgetStart + uint64(i)), Object: cutRef(600 + uint64(i)), Expected: 1, Unit: 1, Amount: 8 * gib, From: x.initial[1], To: x.initial[2]}
}
func (x *controlCuts) reserveUnit(i, j int) c.Request {
	k := uint64(2*i + j)
	return c.Request{Method: 11, Op: x.op(budgetStart + 10 + k), Object: cutRef(610 + uint64(i)), Expected: 1, Unit: 1, Amount: 1, Plan: cutRef(650 + k).ID, Target: x.initial[2]}
}
func (x *controlCuts) lockUnit(i int, winner c.Request) c.Request {
	return c.Request{Method: 12, Op: x.op(budgetStart + 20 + uint64(i)), Object: winner.Object, Expected: 1, Plan: winner.Plan, Reservations: []c.ID{{Issuer: winner.Op.Epoch, Serial: winner.Op.Serial}}}
}

func (x *controlCuts) handleInterruptedBudget(p c.Peer, q c.Request) ([]byte, error) {
	if p != x.initial[1] || q.Op.Epoch != p.Boot {
		return nil, c.ErrDenied
	}
	switch x.self {
	case 2:
		for i, d := range x.interrupted.shares {
			want := x.share(i)
			if q.Object != want.Object || q.Op != want.Op || q.Method != 10 {
				continue
			}
			if q.From != want.From || q.To != want.To || q.Amount != want.Amount || q.Unit != want.Unit {
				return nil, c.ErrDenied
			}
			receipt, e := d.Handle(p, q)
			if e == nil && i == 1 {
				// The target persisted its credit. Leave the source in doubt.
				return nil, errHeld
			}
			return receipt, e
		}
	case 3:
		for i, d := range x.interrupted.physical {
			if q.Object == cutRef(610+uint64(i)) && (q.Method == 11 || q.Method == 12) {
				return d.Handle(p, q)
			}
		}
	}
	return nil, c.ErrDenied
}
func (x *controlCuts) interruptBudget(ctx context.Context) error {
	for i, d := range x.interrupted.shares {
		q := x.share(i)
		if _, err := d.Hold(q); err != nil {
			return err
		}
		changed := q
		changed.To = x.initial[3]
		if _, err := d.Hold(changed); err != c.ErrDenied {
			return fmt.Errorf("redirected debit: %v", err)
		}
		switch i {
		case 0:
			continue // Hold is durable and no bytes have left A.
		case 1:
			if _, err := x.n.Control(ctx, 2, q); !errors.Is(err, portal.RemoteError(-20)) {
				return fmt.Errorf("unexpected 10 reply: %v", err)
			}
		case 2:
			for range 2 {
				st, err := x.call(ctx, 2, q)
				if err != nil {
					return err
				}
				if err = d.Received(x.initial[2], q, st); err != nil {
					return err
				}
			}
			changed = q
			changed.Amount++
			if _, err := x.n.Control(ctx, 2, changed); !errors.Is(err, portal.RemoteError(-5)) {
				return fmt.Errorf("altered credit: %v", err)
			}
		}
	}
	for i, d := range x.interrupted.charges {
		type offer struct {
			q   c.Request
			err error
		}
		both := make(chan offer, 2)
		for j := range 2 {
			q := x.reserveUnit(i, j)
			logical := q
			logical.Object = cutRef(620 + uint64(i))
			if err := d.Charge(logical, c.Prepared, nil); err != nil {
				return err
			}
			go func() {
				raw, e := x.n.Control(ctx, 3, q)
				if e == nil {
					var st c.State
					st, e = c.ParseState(raw)
					if e == nil && (st.Peer != x.initial[3] || st.Progress != 1 || st.Phase != c.Prepared) {
						e = c.ErrInvalid
					}
				}
				both <- offer{q, e}
			}()
		}
		winner, loser := <-both, <-both
		if winner.err != nil {
			winner, loser = loser, winner
		}
		if winner.err != nil || !errors.Is(loser.err, portal.RemoteError(-11)) {
			return fmt.Errorf("last RAM byte %d: %v %v", i, winner.err, loser.err)
		}
		if i == 1 {
			st, e := x.call(ctx, 3, x.lockUnit(i, winner.q))
			if e != nil || st.Phase != c.Decided || st.Peer != x.initial[3] {
				return fmt.Errorf("promise %v %v", st, e)
			}
		}
		// Keep both logical charges until the target proves non-use.
		logf("GLENDA:BUDGET race case=%d winner=%d:%d refused=%d locked=%t", i, winner.q.Op.Epoch, winner.q.Op.Serial, loser.q.Op.Serial, i == 1)
	}
	return nil
}

// The post-boot verifier reads each local journal independently, using
// the original, fully specified request. It cannot assign a new permit.
func (x *controlCuts) auditInterruptedBudget() error {
	phase := "held"
	if x.resume {
		phase = "replay"
	}
	for i, d := range x.interrupted.shares {
		if d == nil {
			continue
		}
		q := x.share(i)
		balance, e := d.Count(1)
		if e != nil {
			return e
		}
		want := c.Accounting{Available: 24 * gib, Pending: 8 * gib}
		wantState := c.State{Phase: c.Prepared, Reason: c.Participants, Generation: 1, Peer: q.From, Progress: q.Amount}
		if i == 2 {
			want.Pending = 0
			wantState.Phase, wantState.Reason, wantState.Peer = c.Settled, c.Clear, q.To
		}
		if x.self == 2 {
			want = c.Accounting{Available: 40 * gib}
			wantState.Phase, wantState.Reason, wantState.Peer = c.Active, c.Clear, q.To
			if i == 0 {
				want.Available = 32 * gib
				wantState = c.State{}
			}
		}
		st, e := d.InspectTransfer(q)
		if balance != want || st != wantState || (x.self == 2 && i == 0 && e != c.ErrDenied) || (wantState.Phase != 0 && e != nil) {
			return fmt.Errorf("transfer journal %d: %v %v %v", i, balance, st, e)
		}
		changed := q
		changed.To = x.initial[3]
		if _, e = d.InspectTransfer(changed); e != c.ErrDenied {
			return c.ErrDenied
		}
		if x.resume {
			if x.self == 1 {
				if _, e = d.Hold(q); e != c.ErrDenied {
					return fmt.Errorf("reused outgoing %d", i)
				}
			} else if _, e = d.Handle(q.From, q); e != c.ErrDenied {
				return fmt.Errorf("old sender credited %d", i)
			}
		}
		logf("GLENDA:BUDGET %s id=%d share=%d op=%d:%d phase=%d free=%d pending=%d", phase, x.self, i, q.Op.Epoch, q.Op.Serial, st.Phase, balance.Available, balance.Pending)
	}
	for i, d := range x.interrupted.charges {
		if d == nil {
			continue
		}
		count, e := d.Count(1)
		if e != nil || count != (c.Accounting{Reserved: 2}) {
			return fmt.Errorf("charge %d %v %v", i, count, e)
		}
		logf("GLENDA:BUDGET %s id=1 plan=%d reserved=2 free=0 use=0", phase, i)
	}
	for i, p := range x.interrupted.physical {
		if p == nil {
			continue
		}
		if p.Available() != ([4]uint64{}) || x.interrupted.backing[i][0] != 0 {
			return c.ErrInvalid
		}
		var winner c.Request
		expected := uint32(c.Prepared)
		if i == 1 {
			expected = c.Decided
		}
		for j := range 2 {
			q := x.reserveUnit(i, j)
			st, e := p.Inspect(x.initial[1], q)
			if e == c.ErrDenied {
				continue
			}
			if e != nil || winner.Op.Valid() || st.Phase != expected || st.Peer != x.initial[3] || st.Progress != 1 {
				return fmt.Errorf("reservation %d %v %v", i, st, e)
			}
			winner = q
		}
		if !winner.Op.Valid() {
			return fmt.Errorf("lost reservation %d", i)
		}
		lock, e := p.Inspect(x.initial[1], x.lockUnit(i, winner))
		if i == 0 && e != c.ErrDenied || i == 1 && (e != nil || lock.Phase != c.Decided || lock.Peer != x.initial[3]) {
			return fmt.Errorf("lock %d %v %v", i, lock, e)
		}
		if e = p.Consume(x.initial[1], winner.Op); e != c.ErrDenied {
			return fmt.Errorf("consumed before permit %d: %v", i, e)
		}
		if x.resume {
			if e = p.Consume(x.peers[1], winner.Op); e != c.ErrDenied {
				return fmt.Errorf("reused promise %d", i)
			}
			if _, e = p.Handle(x.initial[1], winner); e != c.ErrDenied {
				return fmt.Errorf("old placer admitted %d", i)
			}
		}
		logf("GLENDA:BUDGET %s id=3 plan=%d winner=%d:%d phase=%d free=0 use=0 permit=denied", phase, i, winner.Op.Epoch, winner.Op.Serial, expected)
	}
	return nil
}
