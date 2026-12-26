package asyncfile

import (
	"context"
	"glenda/services/network/portal"
	"io"
	"slices"
	"time"
)

type server struct {
	final                     [48]byte
	opening, accepted, closed bool
	reader                    io.ReaderAt
	operands                  []byte
}

func result(r portal.Result) ([]byte, int32) {
	b, e := r.MarshalBinary()
	if e != nil {
		return nil, -7
	}
	return b, 0
}
func echoed(op portal.Op) []byte { return le.AppendUint64(le.AppendUint64(nil, op.Epoch), op.Serial) }
func (e *Endpoint) serve(ctx context.Context, a *portal.Association, f portal.Frame) ([]byte, int32) {
	_, fsID := e.session(a, fs)
	_, fileID := e.session(a, file)
	if f.SID == fsID && f.Method == 1 && f.Op == e.operation(1) {
		switch f.Kind {
		case portal.Invoke:
			return e.open(ctx, a, f)
		case portal.Claim:
			if len(f.Body) != 0 {
				return nil, -7
			}
			e.mu.Lock()
			ready := e.server.reader != nil
			e.mu.Unlock()
			if !ready {
				return nil, portal.InProgress
			}
			b := e.binding(a, file)
			v, err := (portal.Grant{Object: b.Object, OwnerGen: b.OwnerGen, Branch: b.Branch, BranchGen: b.BranchGen}).MarshalBinary()
			if err != nil {
				return nil, -7
			}
			return v, 0
		}
	}
	if f.SID != fileID {
		return nil, portal.NoBinding
	}
	if f.Kind == portal.Check && f.Method == 1 && f.Op == e.operation(2) && len(f.Body) == 0 {
		e.mu.Lock()
		defer e.mu.Unlock()
		if !e.server.accepted {
			return nil, -20
		}
		return result(portal.Result{})
	}
	if f.Kind != portal.Invoke {
		return nil, -2
	}
	c, err := portal.ParseCall(f.Body)
	if err != nil || len(c.Parts) != 0 {
		return nil, -7
	}
	if f.Method == 5 && f.Op == e.operation(7) && c.Signature(f, 16, true, nil) {
		e.mu.Lock()
		e.server.closed = true
		e.mu.Unlock()
		return result(portal.Result{})
	}
	if f.Method != 1 || f.Op != e.operation(2) || !c.Signature(f, 56, true, []portal.Field{{Offset: 16, Kind: 1}, {Offset: 24, Kind: 2}}) {
		return nil, -7
	}
	_, mem := e.session(a, memory)
	_, port := e.session(a, event)
	if c.Selectors[0].Binding != mem || c.Selectors[1].Binding != port {
		return nil, -5
	}
	off := le.Uint64(c.Values[32:])
	pos := le.Uint64(c.Values[40:])
	count := le.Uint32(c.Values[48:])
	if off != 0 || pos != 4096 || count != 65536 || le.Uint32(c.Values[52:]) != 0 {
		return result(portal.Result{Business: 1})
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.server.accepted {
		if !slices.Equal(c.Values, e.server.operands) {
			return nil, portal.Conflict
		}
		return result(portal.Result{})
	}
	if e.server.closed || e.server.reader == nil || a != e.current {
		return nil, portal.NoBinding
	}
	e.server.accepted = true
	e.server.operands = slices.Clone(c.Values)
	go e.read(a, e.server.reader, f.Op, off, count)
	return result(portal.Result{})
}
func (e *Endpoint) open(ctx context.Context, a *portal.Association, f portal.Frame) ([]byte, int32) {
	c, err := portal.ParseCall(f.Body)
	if err != nil || !c.Signature(f, 20, true, nil) || len(c.Parts) != 1 || c.Parts[0].Kind != 1 || c.Parts[0].Bytes != 6 || le.Uint32(c.Values[16:]) != 6 {
		return nil, -7
	}
	p := c.Parts[0]
	req := portal.Transfer{Purpose: 1, Mode: e.cfg.TransferMode, Context: e.binding(a, fs).Object.ID, Bytes: 6}
	data, err := a.Take(p.Token, f, req)
	if err != nil {
		return nil, -6
	}
	path := string(data)
	if a.Finish(p.Token) != nil {
		return nil, -21
	}
	if path != "/input" {
		return result(portal.Result{Business: 7})
	}
	e.mu.Lock()
	if e.server.opening {
		e.mu.Unlock()
		return nil, portal.InProgress
	}
	e.server.opening = true
	r := e.server.reader
	e.mu.Unlock()
	defer func() { e.mu.Lock(); e.server.opening = false; e.mu.Unlock() }()
	for _, k := range []int{memory, event} {
		if e.bind(ctx, a, k) != nil {
			return nil, portal.Paused
		}
	}
	if r == nil {
		r, err = e.cfg.Open(ctx, path)
		if err != nil || r == nil {
			return result(portal.Result{Business: 8})
		}
		e.mu.Lock()
		e.server.reader = r
		e.mu.Unlock()
	}
	return result(portal.Result{Payload: echoed(f.Op)})
}
func (e *Endpoint) transfer(ctx context.Context, a *portal.Association, f portal.Frame, req portal.Transfer, data []byte) (portal.Token, error) {
	if req.Mode == 1 {
		return a.Copy(ctx, f, req, data)
	}
	return a.Direct(ctx, f, req, data)
}
func (e *Endpoint) read(a *portal.Association, r io.ReaderAt, op portal.Op, off uint64, count uint32) {
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	data := make([]byte, count)
	n, err := r.ReadAt(data, int64(off))
	if n < 0 || n > len(data) {
		e.cfg.Log("AsyncFile invalid provider prefix")
		return
	}
	outcome := uint32(0)
	if err != nil && err != io.EOF {
		outcome = 8
	}
	mem, _ := e.session(a, memory)
	port, _ := e.session(a, event)
	if mem == 0 || port == 0 {
		return
	}
	if n != 0 {
		req := portal.Transfer{Purpose: 3, Mode: e.cfg.TransferMode, Bytes: uint64(n), Context: e.binding(a, memory).Object.ID}
		if _, err = e.transfer(ctx, a, portal.Frame{Op: op, SID: mem, Remaining: portal.Unlimited}, req, data[:n]); err != nil {
			e.cfg.Log("AsyncFile unconfirmed transfer op=%v err=%v", op, err)
			return
		}
	}
	eventData := make([]byte, 48)
	copy(eventData, echoed(op))
	le.PutUint16(eventData[24:], 1)
	le.PutUint32(eventData[28:], outcome)
	le.PutUint64(eventData[32:], uint64(n))
	e.mu.Lock()
	copy(e.server.final[:], eventData)
	e.mu.Unlock()
	body, _ := (portal.Call{Values: eventData}).MarshalBinary()
	reply, err := rpc(ctx, a, portal.ControlLane, portal.Frame{Kind: portal.Invoke, Internal: true, SID: port, Method: 10, Op: e.internal(), Body: body})
	if err != nil {
		e.cfg.Log("AsyncFile incomplete op=%v err=%v", op, err)
		return
	}
	value, err := portal.ParseResult(reply.Body)
	if err != nil || value.Business != 0 || value.Value != 0 || len(value.Payload)+len(value.Parts) != 0 {
		e.cfg.Log("AsyncFile invalid completion op=%v", op)
		return
	}
	e.cfg.Log("AsyncFile one read epoch=%d serial=%d requested=%d prefix=%d mode=%d", op.Epoch, op.Serial, count, n, e.cfg.TransferMode)
}
