package stream

import (
	"context"
	"io"
	"net"
	"testing"
	"time"

	"glenda/services/network/portal"
)

func TestScalarReceipt(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	endpoints, _ := testNodes(t, ctx, l, true)
	c, err := endpoints[2].Bind(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if _, empty, e := c.AcceptTracked(ctx, Nonblock); e != ErrAgain {
		t.Fatal("expected empty listener", e)
	} else if n, e := empty.Check(ctx); n != 0 || e != ErrAgain {
		t.Fatal("lost terminal would-block", n, e)
	}
	peer, err := net.DialTimeout("tcp", l.Addr().String(), time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	if err = peer.SetDeadline(time.Now().Add(5 * time.Second)); err != nil {
		t.Fatal(err)
	}
	id, accept, err := c.AcceptTracked(ctx, 0)
	if err != nil {
		t.Fatal(err)
	}
	if _, e := (Receipt{}).Check(ctx); e != portal.ErrDenied {
		t.Fatal(e)
	}
	for _, data := range [][]byte{nil, make([]byte, MaxBytes+1)} {
		if _, e := c.SubmitSend(ctx, id, data); e != portal.ErrProtocol {
			t.Fatal(e)
		}
	}
	send, err := c.SubmitSend(ctx, id, []byte("once"))
	if err != nil {
		t.Fatal(err)
	}
	var b [4]byte
	if _, err = io.ReadFull(peer, b[:]); err != nil || string(b[:]) != "once" {
		t.Fatal(err, b)
	}
	for n := 0; n < 3; n++ {
		if n == 2 {
			checkLoan(t, ctx, c, endpoints[3].ep, peer, id)
			if err = c.Close(ctx, id); err != nil {
				t.Fatal(err)
			}
		}
		if v, e := accept.Check(ctx); e != nil || v != id {
			t.Fatal(v, e)
		}
		for {
			v, e := send.Check(ctx)
			if e == ErrAgain && ctx.Err() == nil {
				continue
			}
			if v != 4 || e != nil {
				t.Fatal(v, e)
			}
			break
		}
	}
	if n, e := peer.Read(b[:]); n != 0 || e != io.EOF {
		t.Fatal("second delivery", n, e)
	}
	if err = c.Unbind(ctx); err != nil {
		t.Fatal(err)
	}
	if _, e := send.Check(ctx); e != portal.RemoteError(portal.NoBinding) {
		t.Fatal("unbound operation", e)
	}
}

// Retain a copy of the original wire descriptor in this test only. Both
// the duplicate Invoke and Check must succeed after the loan is spent.
func checkLoan(t *testing.T, ctx context.Context, c *Client, provider *Endpoint, peer net.Conn, id uint64) {
	t.Helper()
	r := Receipt{client: c, op: c.e.Next(), method: 2, limit: 4}
	f := portal.Frame{Kind: portal.Invoke, Method: r.method, SID: c.a.sid, Op: r.op, Remaining: portal.Unlimited}
	transfer := part(1, c.b.Object.ID, 4)
	token, e := c.a.link.Copy(ctx, f, transfer, []byte("loan"))
	if e != nil {
		t.Fatal(e)
	}
	values := le.AppendUint64(nil, r.op.Epoch)
	values = le.AppendUint64(values, r.op.Serial)
	values = le.AppendUint64(values, id)
	values = le.AppendUint32(values, 0)
	values = le.AppendUint32(values, 4)
	f.Body, e = (portal.Call{Values: values, Parts: []portal.Part{{Kind: 1, Bytes: 4, Token: token}}}).MarshalBinary()
	if e != nil {
		t.Fatal(e)
	}
	initial, e := c.a.link.Call(ctx, portal.BusinessLane, f)
	if e != nil || initial.Status != portal.InProgress {
		t.Fatal(e, initial.Status)
	}
	var b [4]byte
	if _, e = io.ReadFull(peer, b[:]); e != nil || string(b[:]) != "loan" {
		t.Fatal(e, b)
	}
	phase, next, e := c.a.link.Status(ctx, f, portal.BusinessLane, token)
	if e != nil || phase != 4 || next != 4 {
		t.Fatal("loan not finished", phase, next, e)
	}
	other := provider.node.Load().Association(2)
	if e = other.Finish(token); e != portal.ErrDenied {
		t.Fatal("loan finished twice", e)
	}
	for range 2 {
		if e = c.a.link.Release(ctx, f, portal.BusinessLane, token); e != nil {
			t.Fatal(e)
		}
	}
	if _, e = other.Take(token, f, transfer); e != portal.ErrDenied {
		t.Fatal("loan resurrected", e)
	}
	for {
		result, e := r.Check(ctx)
		if e == ErrAgain && ctx.Err() == nil {
			continue
		}
		if e != nil || result != 4 {
			t.Fatal(result, e)
		}
		break
	}
	duplicate, e := c.a.link.Call(ctx, portal.BusinessLane, f)
	if e != nil || duplicate.Status != 0 {
		t.Fatal(e, duplicate.Status)
	}
	result, e := portal.ParseResult(duplicate.Body)
	if e != nil || result.Value != 4 || result.Business != 0 {
		t.Fatal(e, result)
	}
	if n, e := r.Check(ctx); e != nil || n != 4 {
		t.Fatal(n, e)
	}
}
