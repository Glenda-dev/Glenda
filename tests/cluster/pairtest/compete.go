package pairtest

import (
	"context"
	"fmt"

	c "glenda/services/management/control"
	m "glenda/services/management/control/migration"
)

// The receiver has now queued the wake behind the first cancellation and
// timeout. Keep X and Y reserved and all three application routes held while
// contenders challenge each original waiter on both sides. Only one task
// sends on the remote link. The local owner can execute independently.
func (h *trial) compete(ctx context.Context, movers []*submission) error {
	start := make(chan struct{})
	done := make(chan error, 2)
	for _, remote := range []bool{false, true} {
		go func() {
			<-start
			for _, s := range movers {
				for _, intent := range []m.Outcome{m.Expired, m.Cancelled} {
					var err error
					if remote {
						_, _, err = h.d.Settle(ctx, h.q, s.r, intent)
					} else {
						_, _, err = h.q.Settle(s.r.Waiter, intent)
					}
					if err != c.ErrAgain {
						done <- fmt.Errorf("reserved queue remote=%t wait=%d intent=%d: %v", remote, s.r.Operation.Serial, intent, err)
						return
					}
				}
			}
			done <- nil
		}()
	}
	close(start)
	first, second := <-done, <-done
	if first != nil {
		return first
	}
	if second != nil {
		return second
	}
	for _, s := range movers {
		if _, done := s.t.Query(); done || s.drained {
			return fmt.Errorf("early event %d", s.r.Operation.Serial)
		}
	}
	h.log("GLENDA:C4 held case=%d op=%d:%d start=10 deadline=15 cancel=14 expire=15 x=6 y=6 events=0", h.id, h.g.Operation.Epoch, h.g.Operation.Serial)
	return nil
}
