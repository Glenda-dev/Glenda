package flowtest

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"time"

	"glenda/services/management/system/cluster"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

func takeValues(o portal.Op) []byte {
	b := make([]byte, 40)
	le.PutUint64(b, o.Epoch)
	le.PutUint64(b[8:], o.Serial)
	le.PutUint64(b[24:], portal.Unlimited)
	le.PutUint32(b[32:], 48)
	return b
}

type copyResult struct {
	token portal.Token
	err   error
}

type Batch struct {
	a     *portal.Association
	start time.Time
	take  portal.Frame
	done  [2]chan copyResult
	logf  func(string, ...any)
}

func call(ctx context.Context, a *portal.Association, lane uint8, f portal.Frame) ([]byte, error) {
	r, err := a.Call(ctx, lane, f)
	if err != nil {
		return nil, err
	}
	if r.Status != 0 {
		return nil, portal.RemoteError(r.Status)
	}
	return r.Body, nil
}

// Begin waits for proof that both inbound data handlers are blocked on C.
// The second handler finishes the original read. Only then can CHECK return
// the exact batch. Both stalls remain in place until End sends UNBIND.
func Begin(ctx context.Context, n *node.Node, a *portal.Association, logf func(string, ...any)) (*Batch, error) {
	s := &Batch{a: a, start: time.Now(), logf: logf}
	me, target := a.Self(), a.Peer()
	b, err := binding(me, target)
	if err != nil {
		return nil, err
	}
	out, err := call(ctx, a, portal.ControlLane, portal.Frame{Kind: portal.Bind, Op: op(me.Boot, 1), Internal: true, Body: b, Remaining: portal.Unlimited})
	if err != nil || len(out) != 8 || le.Uint64(out) != namespace+1 {
		return nil, fmt.Errorf("flow bind: %v", err)
	}
	s.take = portal.Frame{Kind: portal.Invoke, Method: 1, SID: le.Uint64(out), Op: op(me.Boot, 2), Remaining: portal.Unlimited}
	f := s.take
	f.Body, err = (portal.Call{Values: takeValues(f.Op)}).MarshalBinary()
	if err != nil {
		return nil, err
	}
	if _, err = call(ctx, a, portal.BusinessLane, f); !errors.Is(err, portal.RemoteError(portal.InProgress)) {
		return nil, fmt.Errorf("flow take: %v", err)
	}
	for i := range s.done {
		s.done[i] = make(chan copyResult, 1)
		go func() {
			parent, req := transfer(me, uint64(i))
			t, err := a.Copy(ctx, parent, req, content(uint64(i)))
			s.done[i] <- copyResult{t, err}
		}()
	}
	query := s.take
	query.Kind = portal.Check
	for {
		out, err = call(ctx, a, portal.ControlLane, query)
		if !errors.Is(err, portal.RemoteError(portal.InProgress)) {
			break
		}
		select {
		case <-time.After(5 * time.Millisecond):
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
	if err != nil {
		return nil, err
	}
	r, err := portal.ParseResult(out)
	want := make([]byte, 64)
	le.PutUint64(want, 1)
	le.PutUint32(want[8:], 1)
	le.PutUint64(want[16:], target.Boot)
	le.PutUint64(want[24:], namespace+13)
	le.PutUint16(want[40:], 2)
	le.PutUint64(want[48:], 1)
	if err != nil || r.Business != 0 || len(r.Parts) != 0 || !bytes.Equal(r.Payload, want) {
		return nil, portal.ErrProtocol
	}
	// A third business request must be refused locally before acceptance.
	if _, e := call(ctx, a, portal.BusinessLane, f); !errors.Is(e, portal.ErrCredit) {
		return nil, fmt.Errorf("unexpected available credit: %v", e)
	}
	v := n.View()
	reply, err := a.Command(ctx, portal.Frame{Kind: portal.MemberMessage, Method: 4, Body: le.AppendUint64(nil, v.Version), Remaining: portal.Unlimited})
	if err != nil {
		return nil, err
	}
	view, err := cluster.ParseView(reply.Body)
	if err != nil || reply.Status != 0 || view.Version != v.Version || view.Cluster != v.Cluster || view.Config != v.Config {
		return nil, portal.ErrProtocol
	}
	cancel := s.take
	cancel.Kind = portal.Cancel
	if b, err := call(ctx, a, portal.ControlLane, cancel); err != nil || len(b) != 0 {
		return nil, fmt.Errorf("flow cancel: %v", err)
	}
	if b, err := call(ctx, a, portal.ControlLane, query); err != nil || !bytes.Equal(b, out) {
		return nil, fmt.Errorf("flow query after cancel: %v", err)
	}
	for i, id := range []uint64{2, 1, 1} {
		ack := portal.Frame{Kind: portal.Invoke, Internal: true, SID: s.take.SID, Op: op(me.Boot, 3+uint64(min(i, 1))), Method: 3, Remaining: portal.Unlimited}
		ack.Body, err = (portal.Call{Values: le.AppendUint64(nil, id)}).MarshalBinary()
		if err != nil {
			return nil, err
		}
		raw, e := call(ctx, a, portal.ControlLane, ack)
		result, dec := portal.ParseResult(raw)
		if e != nil || dec != nil || result.Business != []int64{3, 0, 0}[i] || len(result.Payload) != 0 || len(result.Parts) != 0 || result.Value != 0 {
			return nil, fmt.Errorf("flow ack %d: %v %v", i, e, dec)
		}
	}
	logf("GLENDA:FLOW A source=%d target=%d held=2/2 take=%d W3=%d:%d member=%d cancel=noted check=stable claim=1 wrong=stale duplicate=ok", me.Boot, target.Boot, s.take.Op.Serial, target.Boot, namespace+13, view.Version)
	return s, nil
}

func (s *Batch) End(ctx context.Context) error {
	a, me := s.a, s.a.Self()
	for _, done := range s.done {
		select {
		case <-done:
			return fmt.Errorf("flow: stalled receive returned before revocation")
		default:
		}
	}
	if b, e := call(ctx, a, portal.ControlLane, portal.Frame{Kind: portal.Unbind, Op: op(me.Boot, 5), SID: s.take.SID, Internal: true, Remaining: portal.Unlimited}); e != nil || len(b) != 0 {
		return fmt.Errorf("flow unbind: %v", e)
	}
	query := s.take
	query.Kind = portal.Check
	if _, err := call(ctx, a, portal.ControlLane, query); !errors.Is(err, portal.RemoteError(portal.NoBinding)) {
		return fmt.Errorf("retired sid: %v", err)
	}
	var seen [2]portal.Token
	for i, done := range s.done {
		parent, req := transfer(me, uint64(i))
		var r copyResult
		select {
		case r = <-done:
		case <-ctx.Done():
			return ctx.Err()
		}
		if r.err != nil {
			return r.err
		}
		seen[i] = r.token
		phase, n, e := a.Status(ctx, parent, portal.BusinessLane, r.token)
		if e != nil || phase != 2 || n != req.Bytes {
			return fmt.Errorf("staging phase=%d bytes=%d: %v", phase, n, e)
		}
		wrong := r.token
		wrong.Generation ^= 1 << 63
		if wrong.Generation == 0 {
			wrong.Generation = 1
		}
		if _, _, e = a.Status(ctx, parent, portal.BusinessLane, wrong); !errors.Is(e, portal.RemoteError(-6)) {
			return fmt.Errorf("accepted wrong token: %v", e)
		}
	}
	if seen[0].Slot == seen[1].Slot {
		return portal.ErrProtocol
	}
	for i, token := range seen {
		parent, _ := transfer(me, uint64(i))
		for range 2 {
			if e := a.Release(ctx, parent, portal.BusinessLane, token); e != nil {
				return e
			}
		}
	}
	if err := partial(ctx, a, seen[1]); err != nil {
		return err
	}
	s.logf("GLENDA:FLOW A drained slots=%d,%d reused=%d generation=changed copies=8192 old_sid=denied old_token=denied release=stable prefix=blocked changed=denied elapsed_ns=%d", seen[0].Slot, seen[1].Slot, seen[1].Slot, time.Since(s.start).Nanoseconds())
	return nil
}

// Send independent Portal §5 vectors. The typed Copy API intentionally never
// emits a prefix-only SEAL or a complete buffer with an unexpected digest.
func partial(ctx context.Context, a *portal.Association, old portal.Token) error {
	parent, t := transfer(a.Self(), 2)
	bulk := func(method uint32, b []byte) ([]byte, error) {
		f := parent
		f.Kind, f.Method, f.Body = portal.Bulk, method, b
		return call(ctx, a, portal.BusinessLane, f)
	}
	header := make([]byte, 32)
	le.PutUint16(header, t.Purpose)
	le.PutUint16(header[2:], t.Mode)
	le.PutUint64(header[8:], t.Bytes)
	le.PutUint64(header[16:], t.Context.Issuer)
	le.PutUint64(header[24:], t.Context.Serial)
	token, err := bulk(portal.Begin, header)
	if err != nil || len(token) != 16 {
		return fmt.Errorf("partial begin: %v", err)
	}
	id := portal.Token{Slot: le.Uint64(token), Generation: le.Uint64(token[8:])}
	if id.Slot != old.Slot || id.Generation == old.Generation {
		return fmt.Errorf("expected the freed slot with a fresh generation")
	}
	if err := a.Release(ctx, parent, portal.BusinessLane, old); !errors.Is(err, portal.RemoteError(-5)) {
		return fmt.Errorf("old token on new operation: %v", err)
	}
	previous, _ := transfer(a.Self(), 1)
	if err := a.Release(ctx, previous, portal.BusinessLane, old); err != nil {
		return err
	}
	if phase, n, err := a.Status(ctx, previous, portal.BusinessLane, old); err != nil || phase != 4 || n != t.Bytes {
		return fmt.Errorf("old receipt lost during reuse: %d %d %v", phase, n, err)
	}
	if phase, n, err := a.Status(ctx, parent, portal.BusinessLane, id); err != nil || phase != 1 || n != 0 {
		return fmt.Errorf("old release changed new data: %d %d %v", phase, n, err)
	}
	payload := content(2)
	payload[len(payload)-1] ^= 1
	for i := range 2 {
		chunk := le.AppendUint64(bytes.Clone(token), uint64(i*2048))
		out, e := bulk(portal.Chunk, append(chunk, payload[i*2048:(i+1)*2048]...))
		if e != nil || len(out) != 8 || le.Uint64(out) != uint64((i+1)*2048) {
			return fmt.Errorf("partial chunk %d: %v", i, e)
		}
		if _, e = bulk(portal.Seal, le.AppendUint64(bytes.Clone(token), t.Bytes)); !errors.Is(e, portal.RemoteError([]int32{-11, -5}[i])) {
			return fmt.Errorf("partial seal %d: %v", i, e)
		}
		phase, n, e := a.Status(ctx, parent, portal.BusinessLane, id)
		if e != nil || phase != []uint32{1, 4}[i] || n != uint64((i+1)*2048) {
			return fmt.Errorf("partial status %d: %d %d %v", i, phase, n, e)
		}
	}
	return nil
}
