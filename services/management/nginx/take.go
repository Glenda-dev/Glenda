package nginx

import (
	"context"
	"time"

	"glenda/services/management/control"
	w "glenda/services/management/wait"
)

// A Take deadline is local to the calling machine. Only the proxy there
// observes 0407. The owner serializes its expiry with publication, under
// waits.mu. No claim, lock or output loan is held across a polling delay.
func (s *Service) awaitTake(ctx context.Context, q operation, mem Memory) (answer, error) {
	until := q.arg[6]
	if until != ^uint64(0) && s.cfg.Monotonic == nil {
		return fail(4), nil
	}
	// Internal queries do not claim a batch. Only the final Take travels
	// with the user's numbered operation, even over a remote Portal.
	q.method, q.limit = 7, 0
	var last uint64
	for {
		pause := uint64(time.Millisecond)
		if until != ^uint64(0) {
			now, valid := s.cfg.Monotonic()
			if !valid || int64(now) < 0 || now < last {
				return fail(5), nil
			}
			last = now
			if now >= until {
				q.arg[3] = 1
			} else {
				pause = min(pause, until-now)
			}
		}
		var err error
		q.in, err = s.observeWait(q.tid, w.Op{}, mem)
		if err != nil {
			return fail(2), nil
		}
		var a answer
		if s.cfg.Local == 2 {
			a = s.authority.execute(ctx, q)
		} else {
			a, err = s.call(ctx, q)
		}
		if err != nil || a.code != 0 || a.value == 3 || a.value == retryClaim {
			return a, err
		}
		if a.value != 2 || q.arg[3] != 0 {
			return fail(5), nil
		}
		if err = delay(ctx, time.Duration(pause)); err != nil {
			return answer{}, err
		}
	}
}

const takePolling = ^uint64(0)
const retryClaim = 5

type takeReceipt struct {
	business w.Op
	until    uint64
	code     uint64
}

func (a *authority) probeTake(ctx context.Context, p *waitPort, q operation, op w.Op, now uint64) answer {
	if op.Epoch != workerEpoch || op.Serial == 0 || op.Serial >= space || q.arg[3] > 1 || q.limit != 0 {
		return fail(1)
	}
	r, found := p.receipts[op]
	if found {
		if r.until != q.arg[6] {
			return fail(10)
		}
		if r.code == 0 {
			if r.business != p.op || p.ticket == nil {
				return fail(3)
			}
			// A Portal result transfer is consumed once. Reissue a
			// checked query for the same claim under a fresh output grant.
			if p.take == op && p.claim != 0 && q.sender == 1 {
				return ok(retryClaim)
			}
			return ok(3)
		}
		if r.code != takePolling {
			return fail(r.code)
		}
	} else {
		if len(p.receipts) >= 65536 {
			return fail(5)
		}
		p.rememberTake(op, q.arg[6], takePolling)
	}
	// A port with a granted outstanding claim cannot take a second batch.
	if p.claim != 0 || p.reserved.Valid() && p.reserved != op {
		return fail(10)
	}
	if p.ticket != nil {
		if e := a.progress(ctx, p, q, now); e != nil && e != control.ErrAgain {
			return fail(5)
		}
		if _, done := p.ticket.Query(); done {
			p.reserved = op
			p.rememberTake(op, q.arg[6], 0)
			return ok(3)
		}
	}
	if q.arg[3] == 0 {
		if !found {
			a.cfg.Log("GLENDA:WEB take waiting tid=%d serial=%d take=%d", q.tid, p.op.Serial, op.Serial)
		}
		return ok(2)
	}
	p.rememberTake(op, q.arg[6], 8)
	a.cfg.Log("GLENDA:WEB take timeout tid=%d serial=%d take=%d", q.tid, p.op.Serial, op.Serial)
	return fail(8)
}

func (p *waitPort) rememberTake(op w.Op, until, code uint64) {
	if p.receipts == nil {
		p.receipts = make(map[w.Op]takeReceipt)
	}
	p.receipts[op] = takeReceipt{p.op, until, code}
}
