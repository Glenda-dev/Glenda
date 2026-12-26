package rnic

import (
	"context"
	"glenda/services/network/portal"
)

// Region is a single-use registration over a private staging range, not an
// application pointer. Deregistration precedes copying data to the consumer.
type Region struct {
	q        *Queue
	window   portal.Window
	writable bool
}

func (r *Region) Window() portal.Window { return r.window }
func (q *Queue) register(n int, source []byte) (*Region, error) {
	if n < 1 || n > capacity {
		return nil, portal.ErrProtocol
	}
	q.send.Lock()
	defer q.send.Unlock()
	q.memory.Lock()
	defer q.memory.Unlock()
	q.mu.Lock()
	defer q.mu.Unlock()
	if !q.armed.Load() || q.closed.Load() || q.failed || q.region != nil {
		return nil, portal.ErrDenied
	}
	buf := q.data[block : block+n]
	op := uint64(regWrite)
	if source != nil {
		copy(buf, source)
		op = regRead
	} else {
		clear(buf)
	}
	q.words[4], q.words[5] = uint64(n), 0
	if err := q.command(context.Background(), op); err != nil {
		return nil, err
	}
	w := portal.Window{Address: q.words[10], Bytes: uint64(n), RKey: uint32(q.words[11])}
	if !w.Valid() || q.words[11] > 0xffffffff {
		q.failed = true
		return nil, portal.ErrUnknown
	}
	r := &Region{q: q, window: w, writable: source == nil}
	q.region = r
	return r, nil
}
func (q *Queue) RegisterWrite(n int) (*Region, error) { return q.register(n, nil) }
func (q *Queue) RegisterRead(data []byte) (*Region, error) {
	if len(data) == 0 {
		return nil, portal.ErrProtocol
	}
	return q.register(len(data), data)
}

// Revoke removes hardware permission. Only after matching peer SEAL and a
// successful revoke may a caller publish the returned staging bytes.
func (r *Region) Revoke() ([]byte, error) {
	q := r.q
	q.send.Lock()
	defer q.send.Unlock()
	q.memory.Lock()
	defer q.memory.Unlock()
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.region != r || q.closed.Load() || q.failed {
		return nil, portal.ErrDenied
	}
	if err := q.command(context.Background(), deregister); err != nil {
		return nil, err
	}
	q.region = nil
	buf := q.data[block : block+r.window.Bytes]
	var data []byte
	if r.writable {
		data = append(data, buf...)
	}
	clear(buf)
	return data, nil
}
func (q *Queue) transfer(w portal.Window, b []byte, op uint64) error {
	if !w.Valid() || w.Bytes > capacity || w.Bytes != uint64(len(b)) {
		return portal.ErrProtocol
	}
	q.send.Lock()
	defer q.send.Unlock()
	q.memory.Lock()
	defer q.memory.Unlock()
	q.mu.Lock()
	defer q.mu.Unlock()
	if !q.armed.Load() || q.closed.Load() || q.failed || q.region != nil {
		return portal.ErrDenied
	}
	buf := q.data[block : block+len(b)]
	if op == write {
		copy(buf, b)
	}
	q.words[4], q.words[5], q.words[6], q.words[7] = w.Bytes, 0, w.Address, uint64(w.RKey)
	if err := q.command(context.Background(), op); err != nil {
		return err
	}
	if op == read {
		copy(b, buf)
	}
	clear(buf)
	return nil
}
func (q *Queue) Write(w portal.Window, b []byte) error              { return q.transfer(w, b, write) }
func (q *Queue) Read(w portal.Window, b []byte) error               { return q.transfer(w, b, read) }
func (q *Queue) ExposeRead(src []byte) (portal.Registration, error) { return q.RegisterRead(src) }
func (q *Queue) ExposeWrite(n int) (portal.Registration, error)     { return q.RegisterWrite(n) }
