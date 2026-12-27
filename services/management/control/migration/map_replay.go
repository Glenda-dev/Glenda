package migration

import (
	"context"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// Hold copies of the retired mapping's receipts until the replacement.
// B delivers the old 61 before the new readiness proof. A delivers the
// old 60 after both new translations exist. Neither may refresh the grant,
// even if the sender substitutes the current MapSeq under the old Op.
func (s *moveSession) replayMap(ctx context.Context, x *moveObject) error {
	prior := x.previous
	if !s.cfg.ReplayMaps || prior == nil {
		return nil
	}
	method := uint32(61)
	if s.cfg.Local == 1 {
		method = 60
	}
	send := func(seq uint64) (State, error) {
		var body any = ReportMap{seq, 4, 0, s.plan}
		if method == 60 {
			body = PrepareMap{seq, 1, prior.contents.sent}
		}
		return s.send(ctx, prior, method, body, nil)
	}
	if err := retry(ctx, func() error {
		st, e := send(prior.seq)
		if e != nil {
			return e
		}
		if st.Phase != control.Active || st.Generation != 1 || st.Peer != s.source {
			return control.ErrDenied
		}
		return nil
	}); err != nil {
		return err
	}
	if err := retry(ctx, func() error {
		_, e := send(x.seq)
		if e == portal.RemoteError(-5) {
			return nil
		}
		if e == nil {
			return control.ErrDenied
		}
		return e
	}); err != nil {
		return err
	}
	s.cfg.Log("GLENDA:MOVE late-map node=%d method=%d old=%d new=%d op=%d:%d oldOff=%d newOff=%d duplicate=1 changed=-5",
		s.cfg.Local, method, prior.seq, x.seq, prior.op.Epoch, prior.op.Serial, prior.region.Offset, x.region.Offset)
	return nil
}
