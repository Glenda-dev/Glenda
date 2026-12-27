package stream

import (
	"context"
	"slices"

	"glenda/services/network/portal"
)

// Receipt identifies a scalar operation in its original session. It never
// owns a transfer token or permits a second write. Do not use for Receive,
// whose output token is a single-consumer loan.
type Receipt struct {
	client *Client
	op     portal.Op
	method uint32
	limit  uint64
}

func (r Receipt) Operation() portal.Op { return r.op }

// AcceptTracked returns the accepted socket and its query handle.
func (c *Client) AcceptTracked(ctx context.Context, flags uint32) (uint64, Receipt, error) {
	r := Receipt{client: c, op: c.e.Next(), method: 1}
	id, e := c.Invoke(ctx, r.op, 1, 0, flags, nil, portal.Peer{})
	return id, r, e
}

// SubmitSend submits one bounded write. The receipt, including on an
// ambiguous transport failure, is the only handle for determining progress.
// Never resubmit the buffer to recover an unknown byte count.
func (c *Client) SubmitSend(ctx context.Context, id uint64, p []byte) (Receipt, error) {
	if id == 0 || len(p) == 0 || len(p) > MaxBytes {
		return Receipt{}, portal.ErrProtocol
	}
	r := Receipt{client: c, op: c.e.Next(), method: 2, limit: uint64(len(p))}
	_, e := c.invoke(ctx, r.op, 2, id, 0, p, portal.Peer{}, true)
	return r, e
}

// Check performs one lookup. ErrAgain indicates a pending Send or the
// original would-block result of a nonblocking Accept. Closing a socket
// preserves the binding. Unbind releases it.
func (r Receipt) Check(ctx context.Context) (uint64, error) {
	c := r.client
	if c == nil || (r.method != 1 && r.method != 2) || !slices.Contains(c.b.Methods, r.method) || c.e.link(c.peer) != c.a.link {
		return 0, portal.ErrDenied
	}
	f := portal.Frame{Kind: portal.Check, SID: c.a.sid, Op: r.op, Method: r.method, Remaining: portal.Unlimited}
	out, e := c.a.link.Call(ctx, portal.ControlLane, f)
	if e != nil {
		return 0, e
	}
	if out.Status == portal.InProgress {
		return 0, ErrAgain
	}
	if out.Status != 0 {
		return 0, portal.RemoteError(out.Status)
	}
	result, e := portal.ParseResult(out.Body)
	if e != nil || len(result.Parts) != 0 || len(result.Payload) != 0 {
		return 0, portal.ErrProtocol
	}
	if e = businessError(result.Business); e != nil {
		return 0, e
	}
	if r.method == 1 && result.Value == 0 || r.method == 2 && result.Value > r.limit {
		return 0, portal.ErrProtocol
	}
	return result.Value, nil
}
