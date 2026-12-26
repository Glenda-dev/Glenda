package remote

import (
	"context"
	"io"
	"sync"
	"time"

	"glenda/services/network/portal"
)

type Client struct {
	e        *Endpoint
	key      sessionKey
	ctx      context.Context
	peer     portal.Peer
	binding  portal.Binding
	size     int64
	mu       sync.Mutex
	closed   bool
	cache    *readCache
	released func()
}

func (e *Endpoint) frame(kind uint16, sid uint64, method uint32) portal.Frame {
	n := e.node.Load()
	return portal.Frame{Kind: kind, Internal: true, SID: sid, Method: method, Remaining: portal.Unlimited, Op: portal.Op{Epoch: n.Status().Boot, Serial: namespace + e.serial.Add(1)}}
}

func (e *Endpoint) Bind(ctx context.Context, to uint64, b portal.Binding) (*Client, error) {
	n := e.node.Load()
	if n == nil || b.Protocol != Protocol {
		return nil, portal.ErrDenied
	}
	l := n.Association(to)
	if l == nil {
		return nil, portal.ErrClosed
	}
	body, err := b.MarshalBinary()
	if err != nil {
		return nil, err
	}
	if !e.cfg.Authorize(l.Peer(), b, 0) {
		return nil, portal.ErrDenied
	}
	f := e.frame(portal.Bind, 0, 0)
	f.Body = body
	r, err := l.Call(ctx, portal.ControlLane, f)
	if err != nil {
		return nil, err
	}
	if r.Status != 0 {
		return nil, portal.RemoteError(r.Status)
	}
	if len(r.Body) != 8 {
		return nil, portal.ErrProtocol
	}
	key := sessionKey{l, le.Uint64(r.Body)}
	if key.sid < namespace || key.sid >= 2*namespace {
		return nil, portal.ErrProtocol
	}
	c := &Client{e: e, key: key, ctx: ctx, peer: l.Peer(), binding: b}
	result, err := c.invoke(1, nil, 0)
	if err != nil {
		c.Close()
		return nil, err
	}
	if len(result.Payload) != 12 || le.Uint32(result.Payload[8:]) != 512 || le.Uint64(result.Payload) > 1<<63-1 {
		c.Close()
		return nil, portal.ErrProtocol
	}
	c.size = int64(le.Uint64(result.Payload))
	return c, nil
}
func (c *Client) Close() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return nil
	}
	c.closed = true
	if c.cache != nil {
		clear(c.cache.pages)
	}
	if c.released != nil {
		defer c.released()
	}
	f := c.e.frame(portal.Unbind, c.key.sid, 0)
	r, err := c.key.link.Call(c.ctx, portal.ControlLane, f)
	if err != nil {
		return err
	}
	if r.Status != 0 {
		return portal.RemoteError(r.Status)
	}
	return nil
}

func (c *Client) invoke(method uint32, data []byte, off int64) (out portal.Result, callErr error) {
	var zero portal.Result
	e := c.e
	if c.closed || c.key.link != e.association(c.peer) || !e.cfg.Authorize(c.peer, c.binding, method) {
		return zero, portal.ErrDenied
	}
	l := c.key.link
	f := e.frame(portal.Invoke, c.key.sid, method)
	m := &e.meter
	start := m.begin()
	sample := Sample{Peer: c.peer, SID: f.SID, Op: f.Op, Generation: c.binding.OwnerGen, Kind: f.Kind, Method: method}
	defer func() {
		if callErr == nil && (method == 2 || method == 3) {
			sample.Useful = uint64(len(data))
			sample.Copied = sample.Useful
			sample.Mode = 1
		}
		m.record(start, sample, callErr)
	}()
	var call portal.Call
	var req portal.Transfer
	if method == 2 || method == 3 || method == 5 {
		count := uint32(len(data))
		call.Values = le.AppendUint32(le.AppendUint64(nil, uint64(off)), count)
		if method == 2 {
			call.Parts = []portal.Part{{Kind: 2, Bytes: count}}
			req = transfer(2, c.binding.Object.ID, count)
			op := operation{c.key, method, f.Op}
			e.mu.Lock()
			e.reads[op] = req
			e.mu.Unlock()
			defer func() { e.mu.Lock(); delete(e.reads, op); e.mu.Unlock() }()
		} else if method == 3 {
			t, err := l.Copy(c.ctx, f, transfer(1, c.binding.Object.ID, count), data)
			if err != nil {
				return zero, err
			}
			sample.Mode = 1
			sample.Copied = uint64(len(data))
			call.Parts = []portal.Part{{Kind: 1, Bytes: count, Token: t}}
		}
	}
	var err error
	f.Body, err = call.MarshalBinary()
	if err != nil {
		return zero, err
	}
	r, err := l.Call(c.ctx, portal.BusinessLane, f)
	for err == nil && r.Status == portal.InProgress {
		select {
		case <-c.ctx.Done():
			return zero, c.ctx.Err()
		case <-time.After(200 * time.Microsecond):
		}
		check := f
		check.Kind = portal.Check
		check.Body = nil
		r, err = l.Call(c.ctx, portal.ControlLane, check)
	}
	if err != nil {
		return zero, err
	}
	if r.Status != 0 {
		return zero, portal.RemoteError(r.Status)
	}
	result, err := portal.ParseResult(r.Body)
	if err != nil || !result.Fits(call) {
		return zero, portal.ErrProtocol
	}
	if result.Business != 0 {
		return zero, io.ErrUnexpectedEOF
	}
	if method == 2 || method == 3 {
		if result.Value != uint64(len(data)) {
			return zero, io.ErrUnexpectedEOF
		}
		if method == 2 {
			part := result.Parts[0]
			if part.Bytes != uint32(len(data)) {
				return zero, portal.ErrProtocol
			}
			buf, err := l.Take(part.Token, f, req)
			if err != nil {
				return zero, err
			}
			copy(data, buf)
			if err = l.Finish(part.Token); err != nil {
				return zero, err
			}
		}
	}
	return result, nil
}

func (c *Client) run(method uint32, p []byte, off int64) (int, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if method != 2 && (off < 0 || off > c.size-int64(len(p))) {
		return 0, io.ErrShortWrite
	}
	if off < 0 || off > c.size {
		return 0, io.EOF
	}
	if method == 2 && c.cache != nil {
		return c.readView(p, off)
	}
	n := 0
	for n < len(p) {
		count := min(int64(len(p)-n), maxPart, c.size-off)
		if count == 0 {
			return n, io.EOF
		}
		if _, err := c.invoke(method, p[n:n+int(count)], off); err != nil {
			return n, err
		}
		off += count
		n += int(count)
	}
	return n, nil
}
func (c *Client) ReadAt(p []byte, off int64) (int, error)  { return c.run(2, p, off) }
func (c *Client) WriteAt(p []byte, off int64) (int, error) { return c.run(3, p, off) }
func (c *Client) Sync() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	_, err := c.invoke(4, nil, 0)
	return err
}
func (c *Client) Discard(off int64, count uint32) error {
	if count == 0 || count > maxPart {
		return portal.ErrProtocol
	}
	_, err := c.run(5, make([]byte, count), off)
	return err
}

// Size reports the logical volume size, excluding control partitions.
func (c *Client) Size() int64 { return c.size }
