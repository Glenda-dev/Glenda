package stream

import (
	"context"
	"encoding/binary"
	"errors"
	"io"
	"net"
	"net/netip"
	"slices"
	"time"

	"glenda/services/network/portal"
)

var ErrAgain = errors.New("stream: would block")

type Client struct {
	e    *Endpoint
	peer portal.Peer
	a    association
	b    portal.Binding
}

func (e *Endpoint) Next() portal.Op {
	return portal.Op{Epoch: e.node.Load().Status().Boot, Serial: space + e.serial.Add(1)}
}
func (e *Endpoint) Bind(ctx context.Context, to uint64, b portal.Binding) (*Client, error) {
	n := e.node.Load()
	if n == nil {
		return nil, portal.ErrClosed
	}
	l := n.Association(to)
	if l == nil {
		return nil, portal.ErrClosed
	}
	if b.Protocol != Protocol || !e.cfg.Authorize(l.Peer(), b, 0) {
		return nil, portal.ErrDenied
	}
	body, err := b.MarshalBinary()
	if err != nil {
		return nil, err
	}
	f, err := l.Call(ctx, portal.ControlLane, portal.Frame{Kind: portal.Bind, Internal: true, Op: e.Next(), Remaining: portal.Unlimited, Body: body})
	if err != nil {
		return nil, err
	}
	if f.Status != 0 {
		return nil, portal.RemoteError(f.Status)
	}
	if len(f.Body) != 8 {
		return nil, portal.ErrProtocol
	}
	sid := le.Uint64(f.Body)
	if sid < space || sid >= space*2 {
		return nil, portal.ErrProtocol
	}
	return &Client{e, l.Peer(), association{l, sid}, b}, nil
}
func (c *Client) Unbind(ctx context.Context) error {
	out, err := c.a.link.Call(ctx, portal.ControlLane, portal.Frame{Kind: portal.Unbind, Internal: true, Op: c.e.Next(), SID: c.a.sid, Remaining: portal.Unlimited})
	if err != nil {
		return err
	}
	if out.Status != 0 {
		return portal.RemoteError(out.Status)
	}
	return nil
}
func (c *Client) Accept(ctx context.Context, flags uint32) (uint64, error) {
	return c.Invoke(ctx, c.e.Next(), 1, 0, flags, nil, portal.Peer{})
}
func (c *Client) Send(ctx context.Context, id uint64, p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	n, err := c.Invoke(ctx, c.e.Next(), 2, id, 0, p[:min(len(p), MaxBytes)], portal.Peer{})
	return int(n), err
}

// TrySend asks the provider for one nonblocking write. A successful
// short prefix belongs to the original operation and must not be resent.
func (c *Client) TrySend(ctx context.Context, id uint64, p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	n, err := c.Invoke(ctx, c.e.Next(), 2, id, Nonblock, p[:min(len(p), MaxBytes)], portal.Peer{})
	return int(n), err
}
func (c *Client) Receive(ctx context.Context, id uint64, flags uint32, p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	n, err := c.Invoke(ctx, c.e.Next(), 3, id, flags, p[:min(len(p), MaxBytes)], portal.Peer{})
	if err == nil && n == 0 {
		err = io.EOF
	}
	return int(n), err
}
func (c *Client) Poll(ctx context.Context, id uint64, mask uint32) (uint32, error) {
	n, err := c.Invoke(ctx, c.e.Next(), 4, id, mask, nil, portal.Peer{})
	return uint32(n), err
}
func (c *Client) Shutdown(ctx context.Context, id uint64, how uint32) error {
	_, err := c.Invoke(ctx, c.e.Next(), 5, id, how, nil, portal.Peer{})
	return err
}
func (c *Client) Close(ctx context.Context, id uint64) error {
	_, err := c.Invoke(ctx, c.e.Next(), 6, id, 0, nil, portal.Peer{})
	return err
}
func (c *Client) Assign(ctx context.Context, id uint64, next portal.Peer) error {
	_, err := c.Invoke(ctx, c.e.Next(), 7, id, 0, nil, next)
	return err
}

// Invoke accepts an existing operation identity for adapters that keep the
// original B2/Unix request. It never retries an unknown operation as new.
func (c *Client) Invoke(ctx context.Context, op portal.Op, method uint32, id uint64, flags uint32, p []byte, next portal.Peer) (uint64, error) {
	return c.invoke(ctx, op, method, id, flags, p, next, false)
}

func (c *Client) invoke(ctx context.Context, op portal.Op, method uint32, id uint64, flags uint32, p []byte, next portal.Peer, deferSend bool) (uint64, error) {
	e := c.e
	if !slices.Contains(c.b.Methods, method) || !e.cfg.Authorize(c.peer, c.b, method) || e.link(c.peer) != c.a.link {
		return 0, portal.ErrDenied
	}
	f := portal.Frame{Kind: portal.Invoke, Method: method, SID: c.a.sid, Internal: method == 4 || method == 8 || method == 9, Op: op, Remaining: portal.Unlimited}
	if deadline, ok := ctx.Deadline(); ok {
		left := time.Until(deadline)
		if left <= 0 {
			return 0, context.DeadlineExceeded
		}
		f.Remaining = uint64(left)
	}
	var call portal.Call
	if !f.Internal {
		call.Values = le.AppendUint64(le.AppendUint64(nil, op.Epoch), op.Serial)
	}
	if method != 1 {
		call.Values = le.AppendUint64(call.Values, id)
	}
	if method <= 5 || method == 9 {
		call.Values = le.AppendUint32(call.Values, flags)
	}
	if method == 7 {
		call.Values = le.AppendUint64(le.AppendUint64(call.Values, next.Node), next.Boot)
	}
	var req portal.Transfer
	if method == 2 || method == 3 {
		if len(p) == 0 || len(p) > MaxBytes {
			return 0, portal.ErrProtocol
		}
		size := uint32(len(p))
		call.Values = le.AppendUint32(call.Values, size)
		req = part(uint16(method-1), c.b.Object.ID, size)
		var token portal.Token
		if method == 2 {
			var err error
			token, err = c.a.link.Copy(ctx, f, req, p)
			if err != nil {
				return 0, err
			}
		} else {
			k := expected{c.a, op}
			e.mu.Lock()
			if _, ok := e.in[k]; ok {
				e.mu.Unlock()
				return 0, portal.ErrDuplicate
			}
			e.in[k] = req
			e.mu.Unlock()
			defer func() { e.mu.Lock(); delete(e.in, k); e.mu.Unlock() }()
		}
		call.Parts = []portal.Part{{Kind: req.Purpose, Bytes: size, Token: token}}
	}
	body, err := call.MarshalBinary()
	if err != nil {
		return 0, err
	}
	f.Body = body
	reply, err := c.a.link.Call(ctx, portal.BusinessLane, f)
	if deferSend && method == 2 && err == nil && (reply.Status == portal.InProgress || reply.Status == 0) {
		// Admission alone conveys no byte count. Keep neither the payload
		// nor the spent BULK token. Only Check may recover the result.
		return 0, nil
	}
	delay := 200 * time.Microsecond
	for err == nil && reply.Status == portal.InProgress {
		select {
		case <-ctx.Done():
			cancel := f
			cancel.Kind = portal.Cancel
			cancel.Body = nil
			stop, done := context.WithTimeout(context.Background(), time.Second)
			c.a.link.Call(stop, portal.ControlLane, cancel)
			done()
			return 0, ctx.Err()
		case <-time.After(delay):
		}
		delay = min(20*time.Millisecond, delay*2)
		check := f
		check.Kind = portal.Check
		check.Body = nil
		reply, err = c.a.link.Call(ctx, portal.ControlLane, check)
	}
	if err != nil {
		return 0, err
	}
	if reply.Status != 0 {
		return 0, portal.RemoteError(reply.Status)
	}
	r, err := portal.ParseResult(reply.Body)
	if err != nil || !r.Fits(call) || len(r.Payload) != 0 {
		return 0, portal.ErrProtocol
	}
	if err := businessError(r.Business); err != nil {
		return 0, err
	}
	if (method == 2 || method == 3) && r.Value > uint64(len(p)) {
		return 0, portal.ErrProtocol
	}
	if method == 3 {
		out := r.Parts[0]
		if uint64(out.Bytes) != r.Value {
			return 0, portal.ErrProtocol
		}
		if out.Bytes != 0 {
			req.Bytes = r.Value
			data, err := c.a.link.Take(out.Token, f, req)
			if err != nil {
				return 0, err
			}
			copy(p, data)
			if err = c.a.link.Finish(out.Token); err != nil {
				return 0, err
			}
		}
	}
	return r.Value, nil
}

func (c *Client) Peer(ctx context.Context, id uint64) (netip.AddrPort, error) {
	v, err := c.Invoke(ctx, c.e.Next(), 8, id, 0, nil, portal.Peer{})
	if err != nil {
		return netip.AddrPort{}, err
	}
	if v>>48 != 0 || uint16(v) == 0 {
		return netip.AddrPort{}, portal.ErrProtocol
	}
	var ip [4]byte
	binary.BigEndian.PutUint32(ip[:], uint32(v>>16))
	return netip.AddrPortFrom(netip.AddrFrom4(ip), uint16(v)), nil
}
func (c *Client) SetNoDelay(ctx context.Context, id uint64, enabled bool) error {
	var flag uint32
	if enabled {
		flag = 1
	}
	_, err := c.Invoke(ctx, c.e.Next(), 9, id, flag, nil, portal.Peer{})
	return err
}

func businessError(code int64) error {
	switch code {
	case 0:
		return nil
	case again:
		return ErrAgain
	case closed:
		return net.ErrClosed
	case failure:
		return io.ErrUnexpectedEOF
	case unsupported:
		return errors.ErrUnsupported
	case exhausted:
		return portal.ErrCredit
	default:
		return portal.ErrProtocol
	}
}
