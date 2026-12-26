package nginx

import (
	"bytes"
	"context"
	"crypto/sha256"
	"glenda/services/network/portal"
	"time"
)

// A private control-plane image never contains local Unix socket handles:
// references name the two ends of one drained pair, reallocated locally.
// The authenticated association and both boot epochs identify the carriers.
const stateBytes = 16384
const controlSerial = planSerial + 16

func isState(f portal.Frame) bool {
	return f.Kind == portal.Bulk && f.Internal && f.SID == 0 && (f.Op.Serial == controlSerial+4 || f.Op.Serial == controlSerial+5)
}
func stateTransfer(id portal.ID) portal.Transfer {
	return portal.Transfer{Purpose: 4, Mode: 1, Bytes: 40 + stateBytes, Context: id}
}
func (x *Movement) syncState(ctx context.Context, stage uint64) error {
	cfg := x.s.cfg
	a := x.s.network.Association(3 - cfg.Local)
	if a == nil || a.RecoveryOnly() || !cfg.Admit() {
		return portal.ErrClosed
	}
	src, dst := a.Self(), a.Peer()
	if cfg.Local == 2 {
		src, dst = dst, src
	}
	id := portal.ID{Issuer: src.Boot, Serial: controlSerial + stage}
	f := portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op{Epoch: id.Issuer, Serial: id.Serial}, Remaining: portal.Unlimited}
	header := le.AppendUint64(le.AppendUint64(le.AppendUint64(bytes.Clone(x.app[:]), src.Boot), dst.Boot), stage)
	t := stateTransfer(id)
	state := make([]byte, stateBytes)
	if cfg.Local == 1 {
		// State(5) is called only from the real EventDrained handler.
		if e := x.local.State(stage, 1, state); e != nil {
			return e
		}
		if _, e := a.Copy(ctx, f, t, append(header, state...)); e != nil {
			return e
		}
	} else {
		for {
			tok, b, e := a.TakeSealed(f, t)
			if e == nil {
				match := len(b) == int(t.Bytes) && bytes.Equal(b[:40], header)
				if match {
					copy(state, b[40:])
				}
				if e = a.Finish(tok); e != nil {
					return e
				}
				if !match || !cfg.Admit() || x.s.link(src) != a {
					return portal.ErrDenied
				}
				if e = x.local.State(stage, 2, state); e != nil {
					return e
				}
				break
			}
			if e != portal.ErrDenied || x.s.link(src) != a {
				return e
			}
			if e = delay(ctx, 10*time.Millisecond); e != nil {
				return e
			}
		}
	}
	cfg.Log("GLENDA:WEB control node=%d stage=%d digest=%x", cfg.Local, stage, sha256.Sum256(state))
	return nil
}
