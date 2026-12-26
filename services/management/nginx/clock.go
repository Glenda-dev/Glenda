package nginx

import (
	"sync"
	"time"
)

// The origin belongs to the live authority on B. Local and Portal calls
// reach this same object before fork, during migration and after A leaves.
// A bound session cannot be reattached to a different B boot. Only the
// returned scalar crosses Portal. The pointer to the result stays local.
type timeDomain struct {
	mu     sync.Mutex
	origin time.Time
	last   uint64
	seen   [2][2]bool
}

func (a *authority) readTime(q operation) answer {
	if a.cfg.Local != 2 || q.sender < 1 || q.sender > 2 || !a.cfg.Admit() || a.uncertain.Load() {
		return fail(denied)
	}
	id := q.arg[0]
	if q.method != 1 || id > 1 || q.arg != [7]uint64{id} || len(q.in) != 0 || q.limit != 0 {
		return fail(invalid)
	}
	c := &a.clock
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.origin.IsZero() {
		return fail(denied)
	}
	var now uint64
	if id == 0 {
		// Wall clock corrections never move the monotonic origin.
		stamp := time.Now().UnixNano()
		if stamp < 0 {
			return fail(75)
		}
		now = uint64(stamp)
	} else {
		elapsed := time.Since(c.origin)
		if elapsed < 0 || uint64(elapsed) < c.last {
			return fail(5)
		}
		now = uint64(elapsed)
		c.last = now
	}
	if !c.seen[q.sender-1][id] {
		c.seen[q.sender-1][id] = true
		a.cfg.Log("GLENDA:WEB clock provider=2 sender=%d id=%d ns=%d tid=%d", q.sender, id, now, q.tid)
	}
	return ok(now)
}
