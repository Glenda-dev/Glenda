package nginx

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"glenda/services/network/portal"
	"reflect"
	"slices"
	"sync"
	"sync/atomic"
	"time"
)

const space = 1 << 54

type session struct {
	a   *portal.Association
	sid uint64
}
type pending struct {
	session
	op portal.Op
}
type record struct {
	session
	method uint32
	hash   [32]byte
	body   []byte
	status int32
	done   atomic.Bool
}
type transport struct {
	sessions sync.Map
	outputs  sync.Map
	mu       sync.Mutex
	history  map[portal.Op]*record
	through  uint64
	numbered int
	ready    atomic.Bool
}

func binding(k identity) portal.Binding {
	b := portal.Binding{Actor: portal.ID{Issuer: 1, Serial: k.pid}, Partition: portal.ID{Issuer: 1, Serial: space}, Branch: portal.ID{Issuer: 1, Serial: k.tid}, BranchGen: 1, Object: portal.Ref{ID: portal.ID{Issuer: 2, Serial: space + k.h}}, OwnerGen: 1}
	switch k.h {
	case Clock:
		b.Protocol = "glenda.unix.Clock@1.0.0"
		b.Methods = []uint32{1}
	case wordHandle:
		b.Protocol = "glenda.wait.Word@1.0.0"
		b.Methods = []uint32{1, 2, 3}
	case readyHandle:
		b.Protocol = "glenda.wait.Ready@1.0.0"
		b.Methods = []uint32{1, 2, 3}
	case pipeHandle:
		b.Protocol = "glenda.wait.Pipe@1.0.0"
		b.Methods = []uint32{1}
	case factoryHandle:
		b.Protocol = "glenda.event.PortFactory@1.0.0"
		b.Methods = []uint32{1}
	case portBase + k.tid:
		b.Protocol = "glenda.event.Port@1.0.0"
		b.Methods = []uint32{1, 3, 6, 7}
	case Files:
		b.Protocol = "glenda.unix.Files@1.0.0"
		b.Methods = []uint32{1, 2, 3, 4, 6, 8, 9, 11, 12, 14, 15, 23}
	case Socket:
		b.Protocol = "glenda.unix.Socket@1.0.0"
		b.Methods = []uint32{1, 2, 3, 5, 6, 7, 8, 9, 10, 13}
	case Wait:
		b.Protocol = "glenda.unix.Wait@1.0.0"
		b.Methods = []uint32{1, 2, 3, 4, 5, 6, 7, 10}
	}
	return b
}
func owns(f portal.Frame) bool {
	if f.Kind == portal.Bind {
		b, e := portal.ParseBinding(f.Body)
		return e == nil && b.Partition == (portal.ID{Issuer: 1, Serial: space})
	}
	return f.SID >= space && f.SID < space*2
}
func (s *Service) link(p portal.Peer) *portal.Association {
	if s.closed.Load() || s.network == nil || !s.cfg.Admit() || p.Node+s.cfg.Local != 3 {
		return nil
	}
	a := s.network.Association(p.Node)
	if a == nil || a.Peer() != p {
		return nil
	}
	return a
}
func (s *Service) Configure(base portal.Config) portal.Config {
	c := base
	c.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if !owns(f) {
			if base.Classify != nil {
				return base.Classify(p, l, f)
			}
			return portal.Deny
		}
		if !f.Internal && f.Kind == portal.Bind {
			return portal.Deny
		}
		switch f.Kind {
		case portal.Bind:
			return portal.New
		case portal.Check:
			return portal.Progress
		case portal.Invoke, portal.Bulk:
			if l == portal.BusinessLane {
				return portal.Progress
			}
		}
		return portal.Deny
	}
	c.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if !owns(f) {
			return base.Authorize != nil && base.Authorize(p, f, t)
		}
		a := s.link(p)
		if a == nil || t.Mode != 1 || t.Bytes > maximum {
			return false
		}
		k := session{a, f.SID}
		if t.Purpose == 2 {
			x, ok := s.remote.outputs.Load(pending{k, f.Op})
			if !ok {
				return false
			}
			want := x.(portal.Transfer)
			if t.Bytes > want.Bytes {
				return false
			}
			want.Bytes = t.Bytes
			return want == t
		}
		x, ok := s.remote.sessions.Load(k)
		return ok && s.cfg.Local == 2 && (f.Internal && f.Op.Epoch == p.Boot || !f.Internal && f.Op.Epoch == workerEpoch) && t.Index == 0 && t.Purpose == 1 && t.Context == binding(x.(identity)).Object.ID
	}
	c.Handle = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if !owns(f) {
			if base.Handle != nil {
				return base.Handle(ctx, p, l, f)
			}
			return nil, -5
		}
		a := s.link(p)
		if a == nil || s.cfg.Local != 2 || f.Internal && (f.Op.Epoch != p.Boot || f.Op.Serial <= space || f.Op.Serial >= 2*space) || !f.Internal && (f.Op.Epoch != workerEpoch || f.Op.Serial >= space) {
			return nil, -5
		}
		return s.serve(a, f)
	}
	return c
}
func (s *Service) serve(a *portal.Association, f portal.Frame) ([]byte, int32) {
	t := &s.remote
	if f.Kind == portal.Bind {
		b, e := portal.ParseBinding(f.Body)
		if e != nil {
			return nil, -5
		}
		k := identity{b.Actor.Serial, b.Branch.Serial, b.Object.ID.Serial - space}
		if !s.cfg.thread(k) || binding(k).Protocol == "" || !reflect.DeepEqual(binding(k), b) {
			return nil, -5
		}
		if !t.ready.Load() {
			return nil, -11
		}
		sid := space + k.tid<<20 + (k.pid-s.cfg.Master)<<18 + k.h
		sess := session{a, sid}
		if x, seen := t.sessions.LoadOrStore(sess, k); seen && x != k {
			return nil, -5
		}
		return le.AppendUint64(nil, sid), 0
	}
	sess := session{a, f.SID}
	val, ok := t.sessions.Load(sess)
	if !ok {
		return nil, portal.NoBinding
	}
	k := val.(identity)
	b := binding(k)
	if f.Internal == numbered(k.h, f.Method) || !slices.Contains(b.Methods, f.Method) {
		return nil, -5
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if r := t.history[f.Op]; r != nil {
		if r.session != sess || r.method != f.Method || f.Kind == portal.Invoke && r.hash != sha256.Sum256(f.Body) {
			return nil, -5
		}
		if !r.done.Load() {
			return nil, portal.InProgress
		}
		return r.body, r.status
	}
	if f.Kind != portal.Invoke || f.Internal && f.Op.Serial <= t.through {
		return nil, -20
	}
	c, e := portal.ParseCall(f.Body)
	if e != nil || !c.Signature(f, 56, !f.Internal, nil) || len(c.Parts) > 2 {
		return nil, -5
	}
	q := operation{identity: k, method: f.Method, op: f.Op, sender: a.Peer().Node}
	for i := range q.arg {
		q.arg[i] = le.Uint64(c.Values[8*i:])
	}
	for i, p := range c.Parts {
		if p.Bytes > maximum || p.Kind == 1 && i != 0 || p.Kind == 2 && i != len(c.Parts)-1 {
			return nil, -5
		}
		if p.Kind == 2 {
			q.limit = p.Bytes
			continue
		}
		q.in, e = take(a, f, b.Object.ID, p)
		if e != nil {
			return nil, -5
		}
	}
	if t.history == nil {
		t.history = make(map[portal.Op]*record)
	}
	if !f.Internal {
		if t.numbered >= 65536 {
			return nil, -11
		}
		t.numbered++
	} else if len(t.history)-t.numbered >= 1024 {
		oldest := ^uint64(0)
		var op portal.Op
		for id, entry := range t.history {
			if id.Serial > space && entry.done.Load() && id.Serial < oldest {
				op, oldest = id, id.Serial
			}
		}
		if op.Serial == 0 {
			return nil, -11
		}
		delete(t.history, op)
		t.through = max(t.through, oldest)
	}
	r := &record{session: sess, method: f.Method, hash: sha256.Sum256(f.Body)}
	t.history[f.Op] = r
	go func() {
		defer r.done.Store(true)
		ctx, cancel := context.WithCancel(context.Background())
		defer cancel()
		go func() {
			select {
			case <-a.Done():
				cancel()
			case <-ctx.Done():
			}
		}()
		result := s.authority.execute(ctx, q)
		if s.authority.uncertain.Load() {
			r.status = -20
			return
		}
		reply := portal.Result{Business: int64(result.code), Value: result.value}
		if result.code == 0 && q.limit > 0 {
			part := c.Parts[len(c.Parts)-1]
			part.Bytes = uint32(len(result.out))
			if part.Bytes > q.limit {
				r.status = -20
				return
			}
			if part.Bytes != 0 {
				tok, e := a.Copy(ctx, f, transfer(b.Object.ID, part), result.out)
				if e != nil {
					r.status = -20
					return
				}
				part.Token = tok
			}
			reply.Parts = []portal.Part{part}
		}
		body, e := reply.MarshalBinary()
		if e != nil {
			r.status = -20
			return
		}
		r.body = body
	}()
	return nil, portal.InProgress
}
func transfer(id portal.ID, p portal.Part) portal.Transfer {
	return portal.Transfer{Purpose: p.Kind, Mode: 1, Index: uint32(p.Index), Bytes: uint64(p.Bytes), Context: id}
}
func take(a *portal.Association, f portal.Frame, id portal.ID, p portal.Part) ([]byte, error) {
	b, e := a.Take(p.Token, f, transfer(id, p))
	if e != nil {
		return nil, e
	}
	return slices.Clone(b), a.Finish(p.Token)
}
func (s *Service) next(a *portal.Association) portal.Op {
	return portal.Op{Epoch: a.Self().Boot, Serial: space + s.serial.Add(1)}
}
func (s *Service) bind(ctx context.Context, k identity) (session, error) {
	a := s.network.Association(2)
	if a == nil || !s.cfg.Admit() {
		return session{}, portal.ErrClosed
	}
	if x, ok := s.remote.sessions.Load(k); ok {
		sess := x.(session)
		if sess.a != a {
			return session{}, portal.ErrClosed
		}
		return sess, nil
	}
	body, e := binding(k).MarshalBinary()
	if e != nil {
		return session{}, e
	}
	for {
		f, e := a.Call(ctx, portal.ControlLane, portal.Frame{Kind: portal.Bind, Internal: true, Op: s.next(a), Body: body, Remaining: portal.Unlimited})
		if e != nil {
			return session{}, e
		}
		if f.Status == -11 {
			if e = delay(ctx, 50*time.Millisecond); e != nil {
				return session{}, e
			}
			continue
		}
		if f.Status != 0 {
			return session{}, portal.RemoteError(f.Status)
		}
		if len(f.Body) != 8 {
			return session{}, portal.ErrProtocol
		}
		sess := session{a, le.Uint64(f.Body)}
		if sess.sid < space || sess.sid >= 2*space {
			return session{}, portal.ErrProtocol
		}
		s.remote.sessions.Store(k, sess)
		return sess, nil
	}
}
func (s *Service) Ready(ctx context.Context) error {
	_, e := s.bind(ctx, identity{s.cfg.Master, s.cfg.Master, Socket})
	return e
}
func (s *Service) call(ctx context.Context, q operation) (answer, error) {
	k, e := s.bind(ctx, q.identity)
	if e != nil {
		return answer{}, e
	}
	a := k.a
	f := portal.Frame{Kind: portal.Invoke, Internal: true, SID: k.sid, Op: s.next(a), Method: q.method, Remaining: portal.Unlimited}
	if numbered(q.h, q.method) {
		f.Internal = false
		f.Op = portal.Op{Epoch: q.arg[0], Serial: q.arg[1]}
	}
	id := binding(q.identity).Object.ID
	var c portal.Call
	c.Values, _ = binary.Append(nil, le, q.arg)
	if len(q.in) > 0 {
		p := portal.Part{Kind: 1, Bytes: uint32(len(q.in))}
		p.Token, e = a.Copy(ctx, f, transfer(id, p), q.in)
		if e != nil {
			return answer{}, e
		}
		c.Parts = append(c.Parts, p)
	}
	if q.limit > 0 {
		p := portal.Part{Kind: 2, Index: uint16(len(c.Parts)), Bytes: q.limit}
		c.Parts = append(c.Parts, p)
		key := pending{k, f.Op}
		s.remote.outputs.Store(key, transfer(id, p))
		defer s.remote.outputs.Delete(key)
	}
	f.Body, e = c.MarshalBinary()
	if e != nil {
		return answer{}, e
	}
	resp, e := a.Call(ctx, portal.BusinessLane, f)
	for d := 200 * time.Microsecond; e == nil && resp.Status == portal.InProgress; d = min(20*time.Millisecond, 2*d) {
		if e = delay(ctx, d); e != nil {
			return answer{}, e
		}
		check := f
		check.Kind = portal.Check
		check.Body = nil
		resp, e = a.Call(ctx, portal.ControlLane, check)
	}
	if e != nil {
		return answer{}, e
	}
	if resp.Status != 0 {
		return answer{}, portal.RemoteError(resp.Status)
	}
	r, e := portal.ParseResult(resp.Body)
	if e != nil || !r.Fits(c) || len(r.Payload) != 0 || r.Business < 0 || r.Business > 4095 {
		return answer{}, portal.ErrProtocol
	}
	out := answer{code: uint64(r.Business), value: r.Value}
	if len(r.Parts) > 0 && r.Parts[0].Bytes != 0 {
		out.out, e = take(a, f, id, r.Parts[0])
	}
	return out, e
}
