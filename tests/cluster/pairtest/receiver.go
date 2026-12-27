package pairtest

import (
	"fmt"

	c "glenda/services/management/control"
	m "glenda/services/management/control/migration"
)

func (h *trial) after(method uint32, body []byte) ([]byte, int32) {
	st, e := c.ParseStateFor(m.WaitFamily, body)
	if e != nil || st.Peer != h.g.Source || st.Generation != h.g.XGeneration {
		return nil, -5
	}
	switch method {
	case 72:
		if h.lost72.CompareAndSwap(false, true) {
			if e := h.unrelated(); e != nil {
				h.done <- e
				return nil, -5
			}
			h.log("GLENDA:PAIR unknown id=%d case=%d op=%d:%d method=72 phase=%d", h.me.Node, h.id, h.g.Operation.Epoch, h.g.Operation.Serial, st.Phase)
			return nil, -20
		}
	case 7:
		if h.queries.Add(1) == 1 && st.Phase == c.Prepared {
			// Two remote intents have arrived while Y was closed. A key wake
			// follows them in the same ordering and selects only the survivor.
			if _, e := h.q.Wake(h.op(81), h.g.Plan.Y, 9, 4); e != c.ErrAgain {
				return nil, -5
			}
		}
	case 73:
		if h.lost73.CompareAndSwap(false, true) {
			h.log("GLENDA:PAIR unknown id=%d case=%d op=%d:%d method=73 phase=%d", h.me.Node, h.id, h.g.Operation.Epoch, h.g.Operation.Serial, st.Phase)
			return nil, -20
		}
		// The observer can fail this trial but cannot rewrite the queue
		// owner's authenticated decision.
		e := h.check(st)
		select {
		case h.done <- e:
		default:
		}
	}
	return body, 0
}

func (h *trial) check(st c.State) error {
	phase, wake, progress := uint32(c.Settled), uint32(1), uint64(4)
	if h.abort() {
		phase, wake, progress = c.Aborted, 0, 0
	}
	if st.Phase != phase || st.Progress != progress || h.queries.Load() != 2 {
		return fmt.Errorf("receiver state %+v queries %d", st, h.queries.Load())
	}
	y := h.g.Plan.Y
	if n, e := h.q.Wake(h.op(81), y, 9, 4); n != wake || e != nil {
		return fmt.Errorf("Y wake %d %v", n, e)
	}
	if n, e := h.q.Wake(h.op(82), y, 9, 4); n != 0 || e != nil {
		return fmt.Errorf("Y remaining %d %v", n, e)
	}
	for i, want := range []m.Outcome{m.Pending, m.Cancelled, m.Expired, m.Woken, m.Pending} {
		item := h.registration(uint64(i + 1))
		out, key, err := h.q.Settle(item.Waiter, m.Exited)
		if want == m.Pending || h.abort() {
			if err != c.ErrDenied {
				return fmt.Errorf("unexpected Y item %d", i)
			}
		} else if err != nil || key != y || out != want {
			return fmt.Errorf("Y winner %d: %v %v", i, out, err)
		} else {
			h.log("GLENDA:C4 receiver case=%d waiter=%d op=%d:%d first=%s winner=%d deadline=%d", h.id, i+1, item.Operation.Epoch, item.Operation.Serial, []string{"cancel", "timeout", "wake"}[i-1], out, item.Deadline)
		}
	}
	h.log("GLENDA:PAIR receiver id=%d case=%d op=%d:%d mode=%d bytes=%d phase=%d progress=%d y-wake=%d queries=2 replay=72,73 unrelated=1", h.me.Node, h.id, h.g.Operation.Epoch, h.g.Operation.Serial, h.g.Mode, 48*progress, st.Phase, st.Progress, wake)
	return nil
}
