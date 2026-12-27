package nginx

import (
	"context"
	"glenda/services/network/network/stream"
	"time"
)

type waiter struct {
	key  uint64
	done chan struct{}
}

func (a *authority) futex(ctx context.Context, q operation) answer {
	v := q.arg
	if a.cfg.LoadWord == nil || v[0]&3 != 0 || q.pid != a.cfg.Worker {
		return fail(denied)
	}
	a.wordMu.Lock()
	defer a.wordMu.Unlock()
	current, e := a.cfg.LoadWord(v[0])
	if e != nil {
		return fail(14)
	}
	op := v[1] &^ 128
	switch op {
	case 0:
		if uint64(current) != v[2] {
			return fail(again)
		}
		if v[3] == 0 {
			return fail(110)
		}
		w := &waiter{v[0], make(chan struct{})}
		a.words[w.key] = append(a.words[w.key], w)
		a.wordMu.Unlock()
		if v[3] <= 1<<63-1 {
			var cancel context.CancelFunc
			ctx, cancel = context.WithTimeout(ctx, time.Duration(v[3]))
			defer cancel()
		}
		select {
		case <-ctx.Done():
		case <-w.done:
		}
		a.wordMu.Lock()
		for i, x := range a.words[w.key] {
			if x == w {
				a.words[w.key] = append(a.words[w.key][:i], a.words[w.key][i+1:]...)
				if ctx.Err() == context.DeadlineExceeded {
					return fail(110)
				}
				return fail(4)
			}
		}
		return ok(0)
	case 1, 3, 4:
		var move uint64
		if op != 1 {
			if v[4] == v[0] || v[4]&3 != 0 {
				return fail(invalid)
			}
			if _, e := a.cfg.LoadWord(v[4]); e != nil {
				return fail(14)
			}
			if op == 4 && uint64(current) != v[5] {
				return fail(again)
			}
			move = uint64(uint32(v[3]))
		}
		queue := a.words[v[0]]
		n := min(v[2], uint64(len(queue)))
		m := min(move, uint64(len(queue))-n)
		for _, w := range queue[:n] {
			close(w.done)
		}
		for _, w := range queue[n : n+m] {
			w.key = v[4]
			a.words[w.key] = append(a.words[w.key], w)
		}
		a.words[v[0]] = queue[n+m:]
		return ok(n + m)
	}
	return fail(unsupported)
}

type watch struct {
	mask, last   uint32
	cookie, edge uint64
	disabled     bool
}

func (d *descriptor) eventRead(n uint32) answer {
	if n < 8 {
		return fail(invalid)
	}
	if d.counter == 0 {
		return fail(again)
	}
	v := d.counter
	if d.flags&1 != 0 {
		v = 1
	}
	d.counter -= v
	d.spaceEdge++
	return answer{value: 8, out: le.AppendUint64(nil, v)}
}
func (d *descriptor) eventWrite(b []byte) answer {
	if len(b) != 8 || le.Uint64(b) == ^uint64(0) {
		return fail(invalid)
	}
	v := le.Uint64(b)
	if v > ^uint64(0)-1-d.counter {
		return fail(again)
	}
	d.counter += v
	d.edge++
	return ok(8)
}

// eventfd reads notify writers, writes notify readers. A semaphore
// read may leave the counter positive without producing a new input edge.
func (d *descriptor) pulse(mask uint32) uint64 {
	if d.kind != event {
		return d.edge
	}
	var n uint64
	if mask&1 != 0 {
		n = d.edge
	}
	if mask&4 != 0 {
		n += d.spaceEdge
	}
	return n
}

type watchKey struct {
	fd   uint32
	open *descriptor
}

func (a *authority) events(q operation, d *descriptor) answer {
	v := q.arg
	switch q.method {
	case 4:
		if v[0]&^0x80000 != 0 {
			return fail(invalid)
		}
		return a.install(&descriptor{kind: epoll, epollOwner: q.pid, flags: uint32(v[0]), watches: make(map[watchKey]*watch)})
	case 5:
		if d == nil || d.kind != epoll {
			return fail(badfd)
		}
		target := uint32(v[2])
		if watched := a.fds[target]; watched != nil && watched.end != nil && watched.end.owner != q.pid {
			return fail(denied)
		}
		if target >= FirstFD && a.fds[target] == nil {
			return fail(badfd)
		}
		if target == uint32(v[0]) || v[1] < 1 || v[1] > 3 {
			return fail(invalid)
		}
		key := watchKey{target, a.fds[target]}
		if d.watches[key] != nil && v[1] == 1 {
			return fail(17)
		}
		if d.watches[key] == nil && v[1] != 1 {
			return fail(2)
		}
		if v[1] == 2 {
			delete(d.watches, key)
		} else {
			d.watches[key] = &watch{mask: uint32(v[3]), cookie: v[4]}
		}
		return ok(0)
	case 10:
		if v[1]&^0x80801 != 0 {
			return fail(invalid)
		}
		return a.install(&descriptor{kind: event, flags: uint32(v[1]), counter: v[0]})
	}
	return fail(unsupported)
}
func (a *authority) ready(ctx context.Context, d *descriptor, mask uint32) (uint32, error) {
	var r uint32
	switch d.kind {
	case datagram:
		return d.packetReady(mask), nil
	case pipe:
		return d.pipeReady(mask), nil
	case event:
		if d.counter != 0 {
			r |= 1
		}
		if d.counter < ^uint64(0)-1 {
			r |= 4
		}
	case listener, conn:
		var ask uint32
		if mask&(1|8192) != 0 {
			ask |= stream.Readable
		}
		if mask&4 != 0 && d.kind == conn && !d.limited() {
			ask |= stream.Writable
		}
		if ask == 0 {
			return 0, nil
		}
		x, e := a.tcp.Poll(ctx, d.id, ask)
		if e != nil {
			return 0, e
		}
		if x&stream.Readable != 0 {
			r |= 1
		}
		if x&stream.Writable != 0 {
			r |= 4
		}
		if x&stream.Hangup != 0 {
			r |= 16 | 8192
		}
	}
	return r, nil
}
func (a *authority) scan(ctx context.Context, q operation) answer {
	a.mu.Lock()
	defer a.mu.Unlock()
	ep := a.fds[uint32(q.arg[0])]
	if ep == nil || ep.kind != epoll || ep.epollOwner != 0 && ep.epollOwner != q.pid {
		return fail(badfd)
	}
	size := 12
	if a.cfg.Machine != 62 {
		size = 16
	}
	if q.limit < uint32(size) || len(q.in)%8 != 0 {
		return fail(invalid)
	}
	var out answer
	for _, item := range a.pollSet(ctx, ep, q.in, true) {
		w, r := item.w, item.mask
		var edge uint64
		if item.fd >= FirstFD {
			if item.d == nil {
				continue
			}
			edge = item.d.pulse(w.mask)
			if item.err != nil {
				r = 8
			}
		}
		r &= w.mask | 24
		old := w.last
		w.last = r
		if w.mask>>31 != 0 && w.edge == edge {
			r &^= old
		}
		w.edge = edge
		if r == 0 {
			continue
		}
		w.disabled = w.mask&(1<<30) != 0
		out.out = le.AppendUint32(out.out, r)
		if size == 16 {
			out.out = le.AppendUint32(out.out, 0)
		}
		out.out = le.AppendUint64(out.out, w.cookie)
		out.value++
		if len(out.out)+size > int(q.limit) {
			break
		}
	}
	return out
}
func (a *authority) wait(ctx context.Context, q operation) answer {
	end := time.Now().Add(time.Duration(min(q.arg[1], 40)) * time.Millisecond)
	for d := time.Millisecond; ; d = min(10*time.Millisecond, 2*d) {
		r := a.scan(ctx, q)
		if r.code != 0 || r.value != 0 || !time.Now().Before(end) {
			return r
		}
		if delay(ctx, min(d, time.Until(end))) != nil {
			return fail(4)
		}
	}
}
