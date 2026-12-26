package stream

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"net"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

const (
	Protocol        = "glenda.net.stream.Streams@1.0.0"
	space    uint64 = 1 << 61
)

var le = binary.LittleEndian

// Authorize is a local policy hook. It must check the exact stream group,
// principal, branch, generation and approved protocol snapshot. Method 0
// is the BIND check. Assign separately checks the new authorized executor.
type Config struct {
	Listener  net.Listener
	Authorize func(portal.Peer, portal.Binding, uint32) bool
	Assign    func(from, to portal.Peer, connection uint64) bool
}
type association struct {
	link *portal.Association
	sid  uint64
}
type session struct {
	binding portal.Binding
	peer    portal.Peer
	busy    int
	closed  bool
}
type key struct {
	principal, partition, branch portal.ID
	branchGen                    uint64
	object                       portal.Ref
	owner                        uint64
	peer                         portal.Peer
	method                       uint32
	op                           portal.Op
}
type work struct {
	fingerprint [32]byte
	cancel      context.CancelFunc
	link        *portal.Association
	sid         uint64
	finished    bool
	status      int32
	body        []byte
}
type expected struct {
	a  association
	op portal.Op
}
type Endpoint struct {
	cfg      Config
	node     atomic.Pointer[node.Node]
	serial   atomic.Uint64
	mu       sync.Mutex
	g        group
	sessions map[association]*session
	jobs     map[key]*work
	in       map[expected]portal.Transfer
	sid      uint64
	blocked  portal.Peer
}

func New(c Config) (*Endpoint, error) {
	if c.Authorize == nil || c.Listener != nil && c.Assign == nil {
		return nil, portal.ErrDenied
	}
	e := &Endpoint{cfg: c, sessions: map[association]*session{}, jobs: map[key]*work{}, in: map[expected]portal.Transfer{}}
	e.g = group{listener: c.Listener, wake: make(chan struct{}), sockets: map[uint64]*socket{}}
	if c.Listener != nil {
		go e.acceptLoop()
	}
	return e, nil
}
func (e *Endpoint) Attach(n *node.Node) { e.node.Store(n) }
func (e *Endpoint) Close() error {
	e.mu.Lock()
	e.g.done = true
	e.g.notify()
	for _, w := range e.jobs {
		if !w.finished {
			w.cancel()
		}
	}
	conns := slices.Clone(e.g.waiting)
	var sockets []*socket
	for _, s := range e.g.sockets {
		sockets = append(sockets, s)
	}
	e.mu.Unlock()
	for _, s := range sockets {
		s.stop()
	}
	for _, c := range conns {
		c.Close()
	}
	if e.cfg.Listener != nil {
		return e.cfg.Listener.Close()
	}
	return nil
}
func (e *Endpoint) link(peer portal.Peer) *portal.Association {
	n := e.node.Load()
	if n == nil {
		return nil
	}
	a := n.Association(peer.Node)
	if a == nil || a.Peer() != peer {
		return nil
	}
	return a
}
func ours(f portal.Frame) bool {
	if f.Kind == portal.Bind {
		b, err := portal.ParseBinding(f.Body)
		return err == nil && b.Protocol == Protocol
	}
	return f.SID >= space && f.SID < 2*space
}
func (e *Endpoint) Configure(base portal.Config) portal.Config {
	cfg := base
	cfg.Classify = func(p portal.Peer, lane uint8, f portal.Frame) portal.Class {
		if !ours(f) {
			if base.Classify != nil {
				return base.Classify(p, lane, f)
			}
			return portal.Deny
		}
		switch f.Kind {
		case portal.Bind:
			return portal.New
		case portal.Unbind, portal.Check, portal.Cancel:
			return portal.Progress
		case portal.Invoke, portal.Bulk:
			if lane != portal.BusinessLane {
				return portal.Deny
			}
			if f.Kind == portal.Invoke && (f.Method == 1 || f.Method == 7) {
				return portal.New
			}
			return portal.Progress
		}
		return portal.Deny
	}
	cfg.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if !ours(f) {
			return base.Authorize != nil && base.Authorize(p, f, t)
		}
		link := e.link(p)
		if link == nil || f.Internal || t.Mode != 1 || t.Index != 0 || t.Bytes > MaxBytes {
			return false
		}
		a := association{link, f.SID}
		e.mu.Lock()
		defer e.mu.Unlock()
		if t.Purpose == 2 {
			return approvedOutput(e.in[expected{a, f.Op}], t)
		}
		s := e.sessions[a]
		return t.Purpose == 1 && s != nil && !s.closed && e.blocked != p && s.binding.Object.ID == t.Context && slices.Contains(s.binding.Methods, 2) && e.cfg.Authorize(p, s.binding, 2)
	}
	cfg.Handle = func(ctx context.Context, p portal.Peer, lane uint8, f portal.Frame) ([]byte, int32) {
		if !ours(f) {
			if base.Handle != nil {
				return base.Handle(ctx, p, lane, f)
			}
			return nil, -5
		}
		return e.serve(p, f)
	}
	return cfg
}

func (e *Endpoint) serve(p portal.Peer, f portal.Frame) ([]byte, int32) {
	link := e.link(p)
	if link == nil || e.g.listener == nil || f.Op.Epoch != p.Boot {
		return nil, -5
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	a := association{link, f.SID}
	if f.Kind == portal.Bind {
		b, err := portal.ParseBinding(f.Body)
		if !f.Internal || err != nil || b.Protocol != Protocol || e.blocked == p || e.sid >= space-1 || !e.cfg.Authorize(p, b, 0) {
			return nil, -5
		}
		e.sid++
		a.sid = space + e.sid
		e.sessions[a] = &session{peer: p, binding: b}
		go func() { <-link.Done(); e.mu.Lock(); delete(e.sessions, a); e.mu.Unlock() }()
		return le.AppendUint64(nil, a.sid), 0
	}
	s := e.sessions[a]
	if s == nil || s.peer != p {
		return nil, portal.NoBinding
	}
	if f.Kind == portal.Unbind {
		if !f.Internal || len(f.Body) != 0 {
			return nil, -7
		}
		s.closed = true
		if s.busy != 0 {
			return nil, -11
		}
		delete(e.sessions, a)
		return nil, 0
	}
	b := s.binding
	if !slices.Contains(b.Methods, f.Method) || f.Method < 1 || f.Method > 9 || f.Internal != (f.Method == 4 || f.Method >= 8) {
		return nil, -5
	}
	k := key{b.Actor, b.Partition, b.Branch, b.BranchGen, b.Object, b.OwnerGen, p, f.Method, f.Op}
	w := e.jobs[k]
	switch f.Kind {
	case portal.Check, portal.Cancel:
		if len(f.Body) != 0 {
			return nil, -7
		}
		if w == nil {
			return nil, -20
		}
		if f.Kind == portal.Cancel {
			w.cancel()
			return nil, 0
		}
		return w.result(a, k.method)
	case portal.Invoke:
		if w != nil {
			if w.fingerprint != sha256.Sum256(f.Body) {
				return nil, portal.Conflict
			}
			return w.result(a, k.method)
		}
	default:
		return nil, -5
	}
	if s.closed || e.blocked == p || !e.cfg.Authorize(p, b, f.Method) {
		return nil, -5
	}
	call, err := portal.ParseCall(f.Body)
	lengths := [10]int{0, 20, 32, 32, 12, 28, 24, 40, 8, 12}
	if err != nil || !call.Signature(f, lengths[f.Method], !f.Internal, nil) {
		return nil, -7
	}
	if !f.Internal && len(e.jobs) >= 8192 {
		return nil, -9
	}
	values := call.Values
	if !f.Internal {
		values = values[16:]
	}
	var conn uint64
	var sock *socket
	var flags, count uint32
	var input []byte
	if f.Method == 1 {
		flags = le.Uint32(values)
	} else {
		conn = le.Uint64(values)
		sock = e.g.sockets[conn]
		if conn == 0 && f.Method == 4 {
			if !slices.Contains(b.Methods, 1) || !e.cfg.Authorize(p, b, 1) {
				return nil, -5
			}
		} else if sock == nil || sock.owner != p || sock.assigned {
			return nil, -5
		}
		if len(values) >= 12 {
			flags = le.Uint32(values[8:])
		}
	}
	if f.Method == 2 || f.Method == 3 {
		count = le.Uint32(values[12:])
		if count == 0 || count > MaxBytes || len(call.Parts) != 1 || call.Parts[0].Kind != uint16(f.Method-1) || call.Parts[0].Bytes != count {
			return nil, -7
		}
		if f.Method == 2 {
			if flags & ^Nonblock != 0 {
				return nil, -17
			}
			token := call.Parts[0].Token
			data, err := link.Take(token, f, part(1, b.Object.ID, count))
			if err != nil {
				return nil, -5
			}
			input = slices.Clone(data)
			if link.Finish(token) != nil {
				return nil, -20
			}
		}
	} else if len(call.Parts) != 0 {
		return nil, -7
	}
	// Idempotent local queries never consume a retained operation slot.
	if f.Internal {
		var res portal.Result
		switch f.Method {
		case 4:
			if conn != 0 {
				res.Value = sock.poll(flags)
			} else {
				if len(e.g.waiting) > 0 {
					res.Value = uint64(flags & Readable)
				}
				if e.g.done {
					res.Value |= uint64(flags & Hangup)
				}
			}
		case 8:
			addr, ok := sock.raw.RemoteAddr().(*net.TCPAddr)
			if !ok || addr == nil || addr.IP.To4() == nil || addr.Port <= 0 || addr.Port > 65535 {
				res.Business = unsupported
			} else {
				res.Value = uint64(binary.BigEndian.Uint32(addr.IP.To4()))<<16 | uint64(addr.Port)
			}
		case 9:
			if flags > 1 {
				return nil, -7
			}
			tcp, ok := sock.raw.(interface{ SetNoDelay(bool) error })
			if !ok {
				res.Business = unsupported
			} else if err := tcp.SetNoDelay(flags != 0); err != nil {
				res.Business = failure
			}
		}
		body, _ := res.MarshalBinary()
		return body, 0
	}
	if f.Method == 7 || f.Method == 6 {
		if sock.pending != 0 {
			return nil, -11
		}
		if f.Method == 7 {
			next := portal.Peer{Node: le.Uint64(values[8:]), Boot: le.Uint64(values[16:])}
			if next == p || next == e.blocked || !e.cfg.Assign(p, next, conn) {
				return nil, -5
			}
			sock.owner = next
			sock.assigned = true
			e.g.notify()
		} else {
			delete(e.g.sockets, conn)
			sock.stop()
		}
	}
	ctx, cancel := context.WithCancel(context.Background())
	if f.Remaining != 0 && f.Remaining <= 1<<63-1 {
		cancel()
		ctx, cancel = context.WithTimeout(context.Background(), time.Duration(f.Remaining))
	}
	w = &work{fingerprint: sha256.Sum256(f.Body), cancel: cancel, link: link, sid: a.sid}
	e.jobs[k] = w
	if f.Method == 6 || f.Method == 7 {
		var res portal.Result

		w.body, _ = res.MarshalBinary()
		w.finished = true
		cancel()
		return w.body, 0
	}
	if sock != nil {
		sock.pending++
	}
	s.busy++
	// Install the replay record before dropping the endpoint lock, even
	// for operations that can settle in the original INVOKE reply.
	finish := func(r portal.Result, status int32) {
		raw, err := r.MarshalBinary()
		if err != nil {
			status = -20
		}
		e.mu.Lock()
		if status == 0 {
			w.body = raw
		}
		w.status = status
		w.finished = true
		if sock != nil {
			sock.pending--
		}
		s.busy--
		cancel()
		e.mu.Unlock()
	}
	// No incoming worker waits for reverse BULK, an accept queue, or
	// socket capacity. A nonblocking read can consume an already staged
	// prefix once. Its reverse transfer still runs outside the worker.
	var prefix []byte
	if flags&Nonblock != 0 && f.Method <= 3 {
		e.mu.Unlock()
		var r portal.Result
		switch f.Method {
		case 1:
			r.Value, r.Business = e.accept(ctx, p, flags)
		case 2:
			r.Value, r.Business = sock.write(input, true)
		case 3:
			prefix, r.Business = sock.receive(ctx, int(count), flags)
			if len(prefix) == 0 && r.Business == 0 {
				r.Parts = []portal.Part{{Kind: 2}}
			}
		}
		if len(prefix) == 0 {
			finish(r, 0)
			e.mu.Lock()
			return w.result(a, k.method)
		}
		e.mu.Lock()
	}
	go func() {
		var r portal.Result
		var status int32
		switch f.Method {
		case 1:
			r.Value, r.Business = e.accept(ctx, p, flags)
		case 2:
			r.Value, r.Business = sock.write(input, flags&Nonblock != 0)
		case 3:
			data := prefix
			if flags&Nonblock == 0 {
				data, r.Business = sock.receive(ctx, int(count), flags)
			}
			if r.Business == 0 {
				var token portal.Token
				if len(data) > 0 {
					var sendErr error
					token, sendErr = link.Copy(ctx, f, part(2, b.Object.ID, uint32(len(data))), data)
					if sendErr != nil {
						status = -20
					}
				}
				r.Value = uint64(len(data))
				r.Parts = []portal.Part{{Kind: 2, Bytes: uint32(len(data)), Token: token}}
			}
		case 5:
			r.Business = sock.shutdown(flags)
		}
		finish(r, status)
	}()
	return nil, portal.InProgress
}

func (w *work) result(a association, method uint32) ([]byte, int32) {
	if !w.finished {
		return nil, portal.InProgress
	}
	if method == 3 && (a.link != w.link || a.sid != w.sid) {
		return nil, -20
	}
	return w.body, w.status
}
func part(kind uint16, id portal.ID, n uint32) portal.Transfer {
	return portal.Transfer{Purpose: kind, Mode: 1, Bytes: uint64(n), Context: id}
}

func approvedOutput(max, actual portal.Transfer) bool {
	if actual.Bytes == 0 || actual.Bytes > max.Bytes {
		return false
	}
	max.Bytes = actual.Bytes
	return max == actual
}
