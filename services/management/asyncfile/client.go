package asyncfile

import (
	"context"
	"glenda/services/network/portal"
	"slices"
	"time"
)

type owner struct {
	opened, closed, revoked     bool
	phase, count, offset, claim uint64
	registered, completion      []byte
	lease                       Heap
	uncertain                   bool
	take                        map[uint64]recorded
	ready                       chan struct{}
}
type recorded struct {
	input []byte
	reply Reply
}

func deny() Reply                { return Reply{Status: -5} }
func invalid() Reply             { return Reply{Status: -7} }
func business(code uint64) Reply { return Reply{Business: code} }
func unknown() Reply             { return Reply{Status: -20} }
func (e *Endpoint) Handle(ctx context.Context, req Request, heap Heap) (Reply, error) {
	if req.PID != e.cfg.PID || req.TID == 0 || req.Serial == 0 || heap == nil {
		return deny(), nil
	}
	b := req.Payload
	if len(b) < 8 || len(b) > 64 {
		return invalid(), nil
	}
	e.producer.Lock()
	defer e.producer.Unlock()
	h := le.Uint64(b)
	e.mu.Lock()
	moved := e.portMoved
	e.mu.Unlock()
	if moved != (e.cfg.Local != 1) || moved && h != 43 && h != 44 {
		return deny(), nil
	}
	if h == 43 || h == 44 {
		return e.port(ctx, h, req.Method, b), nil
	}
	if len(b) < 24 || le.Uint64(b[8:]) != e.cfg.Epoch {
		return invalid(), nil
	}
	serial := le.Uint64(b[16:])
	a := e.link()
	if a == nil {
		return Reply{Status: -11}, nil
	}
	switch {
	case req.Method == 1 && serial == 1 && len(b) == 44 && e.canOpen(h):
		return e.openFile(ctx, a, b, heap), nil
	case h == 45 && req.Method == 1 && len(b) == 64:
		return e.submit(ctx, a, b, heap), nil
	case h == 45 && req.Method == 5 && serial == 7 && len(b) == 24:
		return e.closeFile(ctx, a, b), nil
	}
	return deny(), nil
}
func (e *Endpoint) openFile(ctx context.Context, a *portal.Association, b []byte, heap Heap) Reply {
	if le.Uint32(b[24:]) != 6 || le.Uint64(b[28:]) != 7 || le.Uint64(b[36:]) != 0 {
		return invalid()
	}
	path := make([]byte, 6)
	if heap.Read(0, path) != nil {
		return deny()
	}
	if string(path) != "/input" {
		return business(7)
	}
	for _, k := range []int{fs, memory, event} {
		if err := e.bind(ctx, a, k); err != nil {
			return failure(err)
		}
	}
	e.mu.Lock()
	opened := e.owner.opened
	e.mu.Unlock()
	if !opened {
		sid, _ := e.session(a, fs)
		f := portal.Frame{Kind: portal.Invoke, Method: 1, SID: sid, Op: e.operation(1), Remaining: portal.Unlimited}
		t := portal.Transfer{Purpose: 1, Mode: e.cfg.TransferMode, Bytes: 6, Context: e.binding(a, fs).Object.ID}
		token, err := e.transfer(ctx, a, f, t, path)
		if err != nil {
			return failure(err)
		}
		f.Body, err = (portal.Call{Values: b[8:28], Parts: []portal.Part{{Kind: 1, Index: 0, Bytes: 6, Token: token}}}).MarshalBinary()
		if err != nil {
			return invalid()
		}
		reply, err := rpc(ctx, a, portal.BusinessLane, f)
		if err != nil {
			return failure(err)
		}
		r, err := portal.ParseResult(reply.Body)
		if err != nil {
			return unknown()
		}
		if r.Business != 0 {
			return business(uint64(r.Business))
		}
		if len(r.Parts) != 0 || !slices.Equal(r.Payload, echoed(f.Op)) {
			return unknown()
		}
		f.Kind, f.Body = portal.Claim, nil
		reply, err = rpc(ctx, a, portal.ControlLane, f)
		if err != nil {
			return failure(err)
		}
		grant, err := portal.ParseGrant(reply.Body)
		want := e.binding(a, file)
		if err != nil || grant.Object != want.Object || grant.OwnerGen != want.OwnerGen || grant.Branch != want.Branch || grant.BranchGen != want.BranchGen {
			return deny()
		}
	}
	if err := e.bind(ctx, a, file); err != nil {
		return failure(err)
	}
	e.mu.Lock()
	e.owner.opened = true
	e.mu.Unlock()
	return Reply{Value: 45}
}
func (e *Endpoint) submit(ctx context.Context, a *portal.Association, b []byte, heap Heap) Reply {
	if le.Uint64(b[24:]) != 7 || le.Uint64(b[32:]) != 43 {
		return deny()
	}
	if le.Uint64(b[40:]) != 0 || le.Uint64(b[48:]) != 4096 || le.Uint64(b[56:]) != 65536 {
		return business(1)
	}
	serial := le.Uint64(b[16:])
	sid, _ := e.session(a, file)
	mem, _ := e.session(a, memory)
	port, _ := e.session(a, event)
	e.mu.Lock()
	o := &e.owner
	if !o.opened || o.closed || sid == 0 || mem == 0 || port == 0 {
		e.mu.Unlock()
		return deny()
	}
	if o.phase != 0 {
		same := slices.Equal(b, o.registered)
		pending := o.phase == 1
		e.mu.Unlock()
		if same {
			if pending {
				return unknown()
			}
			return Reply{}
		}
		if serial == 2 {
			return business(10)
		}
		return business(9)
	}
	if serial != 2 {
		e.mu.Unlock()
		return invalid()
	}
	o.registered = slices.Clone(b)
	o.phase, o.count, o.offset = 1, 65536, 4096
	o.lease = heap
	o.ready = make(chan struct{})
	e.mu.Unlock()
	values := slices.Clone(b[8:])
	clear(values[16:32])
	c := portal.Call{Values: values, Selectors: []portal.Selector{{Offset: 16, Kind: 1, Binding: mem}, {Offset: 24, Kind: 2, Binding: port}}}
	body, err := c.MarshalBinary()
	if err != nil {
		return invalid()
	}
	f := portal.Frame{Kind: portal.Invoke, SID: sid, Method: 1, Op: e.operation(serial), Body: body}
	reply, err := rpc(ctx, a, portal.BusinessLane, f)
	if err != nil {
		return failure(err)
	}
	r, err := portal.ParseResult(reply.Body)
	if err != nil || r.Business != 0 || r.Value != 0 || len(r.Payload)+len(r.Parts) != 0 {
		return unknown()
	}
	e.mu.Lock()
	if o.phase == 1 {
		o.phase = 2
	}
	e.mu.Unlock()
	if e.cfg.Faults {
		e.cfg.Log("AsyncFile discard accepted receipt epoch=%d serial=%d", e.cfg.Epoch, serial)
		return unknown()
	}
	return Reply{}
}
func (e *Endpoint) closeFile(ctx context.Context, a *portal.Association, b []byte) Reply {
	sid, _ := e.session(a, file)
	if sid == 0 {
		return deny()
	}
	body, _ := (portal.Call{Values: b[8:]}).MarshalBinary()
	reply, err := rpc(ctx, a, portal.BusinessLane, portal.Frame{Kind: portal.Invoke, SID: sid, Method: 5, Op: e.operation(7), Body: body})
	if err != nil {
		return failure(err)
	}
	r, err := portal.ParseResult(reply.Body)
	if err != nil || r.Business != 0 || r.Value != 0 || len(r.Payload)+len(r.Parts) != 0 {
		return unknown()
	}
	e.mu.Lock()
	e.owner.closed = true
	e.mu.Unlock()
	return Reply{}
}
func (e *Endpoint) complete(a *portal.Association, f portal.Frame) ([]byte, int32) {
	_, sid := e.session(a, event)
	_, mem := e.session(a, memory)
	if f.Kind != portal.Invoke || f.Method != 10 || !f.Internal || f.SID != sid || mem == 0 {
		return nil, -5
	}
	c, err := portal.ParseCall(f.Body)
	if err != nil || !c.Signature(f, 48, false, nil) || len(c.Parts) != 0 {
		return nil, -7
	}
	data := c.Values
	if !slices.Equal(data[:16], echoed(e.operation(2))) || le.Uint64(data[16:]) != 0 || le.Uint32(data[24:]) != 1 || le.Uint64(data[40:]) != 0 {
		return nil, -7
	}
	n := le.Uint64(data[32:])
	e.mu.Lock()
	defer e.mu.Unlock()
	o := &e.owner
	if len(o.completion) != 0 {
		if !slices.Equal(o.completion, data) {
			return nil, portal.Conflict
		}
		return result(portal.Result{})
	}
	if o.uncertain {
		return nil, -20
	}
	if a != e.current || o.phase != 1 && o.phase != 2 || n > o.count {
		return nil, -5
	}
	if o.lease == nil {
		return nil, portal.InProgress
	}
	if n > 0 {
		t := portal.Transfer{Purpose: 3, Mode: e.cfg.TransferMode, Bytes: n, Context: e.binding(a, memory).Object.ID}
		token, b, err := a.TakeSealed(portal.Frame{Op: e.operation(2), SID: mem}, t)
		if err != nil {
			return nil, -6
		}
		// The original Read owns this exact lease. The result must become
		// visible before settlement, even if no consumer ever calls Query.
		lease := o.lease
		o.lease = nil
		offset := o.offset
		e.mu.Unlock()
		err = lease.Write(offset, b)
		finish := a.Finish(token)
		e.mu.Lock()
		if err != nil || finish != nil || a != e.current {
			o.uncertain = true
			close(o.ready)
			return nil, -20
		}
	}
	o.lease = nil
	o.completion = slices.Clone(data)
	o.phase = 3
	e.cfg.Log("Port settle op=%d:2 prefix=%d reserved=0 queued=1 claimed=0", e.cfg.Epoch, n)
	close(o.ready)
	return result(portal.Result{})
}

func (e *Endpoint) port(ctx context.Context, h uint64, method uint32, b []byte) Reply {
	e.mu.Lock()
	defer e.mu.Unlock()
	o := &e.owner
	if o.phase == 0 {
		return business(3)
	}
	if h == 43 && o.revoked {
		return Reply{Status: -14}
	}
	switch {
	case method == 7 && h == 43 && len(b) == 24 && le.Uint64(b[8:]) == e.cfg.Epoch && le.Uint64(b[16:]) == 2:
		if o.phase == 1 || o.phase == 2 {
			ready := o.ready
			e.mu.Unlock()
			select {
			case <-ready:
			case <-ctx.Done():
			case <-time.After(50 * time.Millisecond):
			}
			e.mu.Lock()
		}
		if o.uncertain {
			return unknown()
		}
		return Reply{Value: o.phase}
	case method == 1 && len(b) == 48 && le.Uint64(b[8:]) == e.cfg.Epoch:
		serial := le.Uint64(b[16:])
		if serial == 0 || le.Uint64(b[24:]) != 0 || le.Uint64(b[32:]) != 0 || le.Uint64(b[40:]) != 48 {
			return invalid()
		}
		if old, ok := o.take[serial]; ok {
			if !slices.Equal(old.input, b) {
				return business(10)
			}
			r := old.reply
			e.cfg.Log("Port recover Take epoch=%d serial=%d claim=%d", e.cfg.Epoch, serial, o.claim)
			r.Payload = slices.Clone(r.Payload)
			return r
		}
		if o.take == nil {
			o.take = make(map[uint64]recorded)
		}
		if len(o.take) >= 16 {
			return business(5)
		}
		reply := business(7)
		if o.phase == 3 && o.claim == 0 && (h == 43 && !o.revoked || h == 44 && o.revoked) {
			o.claim = 1
			if o.revoked {
				o.claim = 2
			}
			data := make([]byte, 64)
			le.PutUint64(data, o.claim)
			le.PutUint32(data[8:], 1)
			copy(data[16:], o.completion)
			if o.revoked {
				le.PutUint16(data[42:], 1)
			}
			reply = Reply{Payload: data}
			e.cfg.Log("Port claimed handle=%d serial=%d claim=%d queued=0 claimed=1", h, serial, o.claim)
		}
		o.take[serial] = recorded{slices.Clone(b), reply}
		if e.cfg.Faults && h == 43 && reply.Business == 0 {
			e.cfg.Log("Port discard Take receipt epoch=%d serial=%d claim=%d", e.cfg.Epoch, serial, o.claim)
			return unknown()
		}
		reply.Payload = slices.Clone(reply.Payload)
		return reply
	case method == 3 && len(b) == 16:
		claim := le.Uint64(b[8:])
		if o.phase == 4 && h == 44 && claim == 2 {
			return Reply{}
		}
		if claim == 0 || o.claim != claim || h == 44 && !o.revoked {
			return business(10)
		}
		if h == 43 && e.cfg.Faults {
			if e.cfg.Revoke == nil {
				return deny()
			}
			e.mu.Unlock()
			err := e.cfg.Revoke(ctx, h, claim)
			e.mu.Lock()
			if err != nil {
				return unknown()
			}
			o.revoked = true
			o.claim = 0
			e.cfg.Log("Port consumer drained handle=%d claim=%d queued=1", h, claim)
			return Reply{Status: -14}
		}
		o.phase = 4
		e.cfg.Log("Port acknowledged handle=%d claim=%d queued=0 claimed=0", h, claim)
		return Reply{}
	}
	return invalid()
}
