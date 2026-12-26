package nginx

import (
	"context"
	"sync"
	"time"

	"glenda/services/network/portal"
)

// Use the first file task accepted on the new carrier as the observation
// interval. The event thread on A has no other outstanding B2 request. Its
// successful pending queries have distinct authenticated Portal IDs and can
// only be issued by returning through the original userspace loop. CHECK
// frames and cached Invoke replies never reach observeQuery.
type observation struct {
	mu      sync.Mutex
	active  chan struct{}
	started bool
	first   portal.Op
}

func (a *authority) observeQuery(q operation) {
	if !a.evacuating || q.sender != 1 || q.tid != a.cfg.Worker || q.h != portBase+q.tid || q.method != 7 || q.op.Epoch == 0 || q.op.Serial <= space || q.op.Serial >= 2*space {
		return
	}
	o := &a.overlap
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.active == nil {
		return
	}
	if o.first.Epoch != 0 && (o.first.Epoch != q.op.Epoch || o.first.Serial >= q.op.Serial) {
		return
	}
	a.cfg.Log("GLENDA:WEB overlap query peer=1 pid=%d tid=%d boot=%d rpc=%d epoch=%d serial=%d", q.pid, q.tid, q.op.Epoch, q.op.Serial, q.arg[0], q.arg[1])
	if o.first.Epoch == 0 {
		o.first = q.op
		return
	}
	close(o.active)
	o.active = nil
}
func (a *authority) observeIO(ctx context.Context, q operation) bool {
	if !a.evacuating || q.sender != 2 || q.pid != a.cfg.Worker || q.tid != a.cfg.Worker+1 || q.h != Files || q.method != 9 && q.method != 12 {
		return true
	}
	o := &a.overlap
	o.mu.Lock()
	if o.started {
		o.mu.Unlock()
		return true
	}
	o.started = true
	ch := make(chan struct{})
	o.active = ch
	a.cfg.Log("GLENDA:WEB overlap begin peer=2 pid=%d tid=%d run=2 F%d fd=%d", q.pid, q.tid, q.method, q.arg[0])
	o.mu.Unlock()
	select {
	case <-ch:
		a.cfg.Log("GLENDA:WEB overlap end peer=2 pid=%d tid=%d run=2 F%d fd=%d", q.pid, q.tid, q.method, q.arg[0])
		return true
	case <-ctx.Done():
	case <-time.After(15 * time.Second):
	}
	o.mu.Lock()
	o.active = nil
	o.mu.Unlock()
	return false
}
