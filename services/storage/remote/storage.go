// Package remote serves glenda.storage.Block@1.2.0 over an ordinary Portal
// association. Only the current writer can acquire a session. The server
// performs no filesystem operations.
package remote

import (
	"context"
	"encoding/binary"
	"io"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"glenda/services/management/control"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

const (
	Protocol         = "glenda.storage.Block@1.2.0"
	namespace uint64 = 1 << 60
	maxPart          = 128 << 10
)

var le = binary.LittleEndian

type Volume interface {
	io.ReaderAt
	io.WriterAt
	Sync() error
}
type Config struct {
	Block     Volume
	Views     bool
	Size      int64
	Session   control.Session
	Local     control.Local
	Authorize func(portal.Peer, portal.Binding, uint32) bool
	Ready     func(control.Request, control.Peer) bool
}
type device struct{ Config }

func (d device) Flush(control.Ref) error                      { return d.Block.Sync() }
func (d device) Recover(control.Ref) error                    { return d.Block.Sync() }
func (d device) Ready(q control.Request, p control.Peer) bool { return d.Config.Ready(q, p) }

type sessionKey struct {
	link *portal.Association
	sid  uint64
}
type session struct {
	bind    portal.Binding
	view    *snapshot
	writer  control.Session
	closing bool
	busy    int
	high    uint64
}
type result struct {
	body     []byte
	status   int32
	complete bool
}
type operation struct {
	sessionKey
	method uint32
	op     portal.Op
}
type Endpoint struct {
	meter    meter
	cfg      Config
	node     atomic.Pointer[node.Node]
	serial   atomic.Uint64
	mu       sync.Mutex
	volume   *control.Volume
	view     *snapshot
	sessions map[sessionKey]*session
	pending  map[operation]result
	reads    map[operation]portal.Transfer
	sid      uint64
}

func New(cfg Config) (*Endpoint, error) {
	if cfg.Authorize == nil {
		return nil, control.ErrInvalid
	}
	e := &Endpoint{cfg: cfg, sessions: map[sessionKey]*session{}, pending: map[operation]result{}, reads: map[operation]portal.Transfer{}}
	if cfg.Block != nil {
		if cfg.Size <= 0 || cfg.Ready == nil {
			return nil, control.ErrInvalid
		}
		v, err := control.OpenVolume(cfg.Local, cfg.Session, device{cfg})
		if err != nil {
			return nil, err
		}
		e.volume = v
	}
	return e, nil
}
func (e *Endpoint) Attach(n *node.Node) { e.node.Store(n) }
func (e *Endpoint) association(p portal.Peer) *portal.Association {
	n := e.node.Load()
	if n == nil {
		return nil
	}
	l := n.Association(p.Node)
	if l == nil || l.Peer() != p {
		return nil
	}
	return l
}
func (e *Endpoint) Handle(p control.Peer, q control.Request) ([]byte, error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.volume == nil {
		return nil, control.ErrDenied
	}
	return e.volume.Handle(p, q)
}
func (e *Endpoint) Current() (control.Session, error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.volume == nil {
		return control.Session{}, control.ErrDenied
	}
	return e.volume.Current()
}
func ours(f portal.Frame) bool {
	if f.Kind == portal.Bind {
		b, err := portal.ParseBinding(f.Body)
		return err == nil && b.Protocol == Protocol
	}
	return f.SID >= namespace && f.SID < namespace*2
}

func (e *Endpoint) Configure(base portal.Config) portal.Config {
	out := base
	out.Classify = func(p portal.Peer, l uint8, f portal.Frame) portal.Class {
		if ours(f) {
			switch f.Kind {
			case portal.Bind:
				return portal.New
			case portal.Unbind, portal.Check, portal.Cancel:
				return portal.Progress
			case portal.Invoke, portal.Bulk:
				if l == portal.BusinessLane {
					return portal.Progress
				}
			}
			return portal.Deny
		}
		if base.Classify == nil {
			return portal.Deny
		}
		return base.Classify(p, l, f)
	}
	out.Authorize = func(p portal.Peer, f portal.Frame, t portal.Transfer) bool {
		if !ours(f) {
			return base.Authorize != nil && base.Authorize(p, f, t)
		}
		l := e.association(p)
		if l == nil || !f.Internal || t.Mode != 1 || t.Bytes > maxPart || t.Index != 0 {
			return false
		}
		k := sessionKey{l, f.SID}
		e.mu.Lock()
		defer e.mu.Unlock()
		if t.Purpose == 2 {
			return e.reads[operation{k, 2, f.Op}] == t
		}
		s := e.sessions[k]
		return t.Purpose == 1 && s != nil && !s.closing && s.bind.Object.ID == t.Context && slices.Contains(s.bind.Methods, 3) && e.cfg.Authorize(p, s.bind, 3)
	}
	out.Handle = func(ctx context.Context, p portal.Peer, l uint8, f portal.Frame) ([]byte, int32) {
		if ours(f) {
			return e.serve(p, f)
		}
		if base.Handle == nil {
			return nil, -5
		}
		return base.Handle(ctx, p, l, f)
	}
	return out
}

func (e *Endpoint) serve(peer portal.Peer, f portal.Frame) ([]byte, int32) {
	a := e.association(peer)
	if a == nil || e.volume == nil || !f.Internal || f.Op.Epoch != peer.Boot {
		return nil, -5
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	k := sessionKey{a, f.SID}
	if f.Kind == portal.Bind {
		b, err := portal.ParseBinding(f.Body)
		current, cerr := e.volume.Current()
		if err != nil || cerr != nil || current.Writer != control.Peer(peer) && b.Methods[len(b.Methods)-1] > 2 || b.Protocol != Protocol || b.OwnerGen != current.Generation || b.Object.ID != portal.ID(current.Volume.ID) || b.Object.Sub != current.Volume.Sub || !e.cfg.Authorize(peer, b, 0) || e.sid >= namespace-1 {
			return nil, -5
		}
		e.sid++
		k.sid = namespace + e.sid
		s := &session{bind: b, writer: current}
		if e.cfg.Views && b.Branch.Serial&viewBranch != 0 {
			if err := e.pin(s); err != nil {
				return nil, -5
			}
		}
		e.sessions[k] = s
		go func() {
			<-a.Done()
			e.mu.Lock()
			defer e.mu.Unlock()
			e.forget(k)
			for op := range e.pending {
				if op.sessionKey == k {
					delete(e.pending, op)
				}
			}
		}()
		return le.AppendUint64(nil, k.sid), 0
	}
	s := e.sessions[k]
	if s == nil {
		return nil, -5
	}
	op := operation{k, f.Method, f.Op}
	switch f.Kind {
	case portal.Unbind:
		if len(f.Body) != 0 {
			return nil, -7
		}
		s.closing = true
		if s.busy != 0 {
			return nil, -11
		}
		e.forget(k)
		return nil, 0
	case portal.Check:
		if len(f.Body) != 0 {
			return nil, -7
		}
		r, found := e.pending[op]
		if !found {
			return nil, -6
		}
		if !r.complete {
			return nil, portal.InProgress
		}
		return r.body, r.status
	case portal.Invoke:
		if s.closing || !slices.Contains(s.bind.Methods, f.Method) || !e.cfg.Authorize(peer, s.bind, f.Method) {
			return nil, -5
		}
	default:
		return nil, -5
	}
	if f.Op.Serial <= s.high {
		return nil, portal.Conflict
	}
	call, err := portal.ParseCall(f.Body)
	if err != nil || len(call.Selectors) != 0 {
		return nil, -7
	}
	length := 0
	if f.Method == 2 || f.Method == 3 || f.Method == 5 {
		length = 12
	}
	if !call.Signature(f, length, false, nil) {
		return nil, -7
	}
	var off int64
	var count uint32
	if length != 0 {
		off = int64(le.Uint64(call.Values))
		count = le.Uint32(call.Values[8:])
		if off < 0 || count == 0 || count > maxPart || off > e.cfg.Size-int64(count) {
			return nil, -7
		}
	}
	if f.Method == 2 || f.Method == 3 {
		if len(call.Parts) != 1 || call.Parts[0].Bytes != count || call.Parts[0].Kind != uint16(4-f.Method) {
			return nil, -7
		}
	} else if len(call.Parts) != 0 {
		return nil, -7
	}
	ticket, err := e.volume.Begin(s.writer)
	if err != nil {
		return nil, -5
	}
	s.high = f.Op.Serial
	// Serial clients consume the preceding result before issuing a new
	// operation. Never discard unfinished transmissions.
	for prev, r := range e.pending {
		if prev.sessionKey == k && r.complete {
			delete(e.pending, prev)
		}
	}
	state := result{complete: true}
	var res portal.Result
	switch f.Method {
	case 1:
		res.Payload = le.AppendUint32(le.AppendUint64(nil, uint64(e.cfg.Size)), 512)
	case 2:
		buf := make([]byte, count)
		n, err := e.cfg.Block.ReadAt(buf, off)
		if n != len(buf) || err != nil {
			res.Business = 2
			break
		}
		if s.view != nil {
			s.view.restore(buf, off)
		}
		e.volume.Finish(ticket)
		s.busy++
		e.pending[op] = result{}
		go e.output(a, s, f, op, buf)
		return nil, portal.InProgress
	case 3:
		t := call.Parts[0].Token
		data, err := a.Take(t, f, transfer(1, s.bind.Object.ID, count))
		if err != nil {
			state.status = -5
			break
		}
		if e.view != nil && e.view.capture(e.cfg.Block, off, int64(count)) != nil {
			a.Finish(t)
			res.Business = 2
			break
		}
		n, err := e.cfg.Block.WriteAt(data, off)
		a.Finish(t)
		if n != len(data) || err != nil {
			res.Business = 2
		} else {
			res.Value = uint64(n)
		}
	case 4:
		if e.cfg.Block.Sync() != nil {
			res.Business = 2
		}
	case 5:
		if e.view != nil && e.view.capture(e.cfg.Block, off, int64(count)) != nil {
			res.Business = 2
			break
		}
		n, err := e.cfg.Block.WriteAt(make([]byte, count), off)
		if n != int(count) || err != nil {
			res.Business = 2
		}
	default:
		state.status = -17
	}
	e.volume.Finish(ticket)
	if state.status == 0 {
		state.body, _ = res.MarshalBinary()
	}
	e.pending[op] = state
	return state.body, state.status
}

func transfer(purpose uint16, id portal.ID, count uint32) portal.Transfer {
	return portal.Transfer{Purpose: purpose, Mode: 1, Bytes: uint64(count), Context: id}
}
func (e *Endpoint) output(a *portal.Association, s *session, f portal.Frame, op operation, data []byte) {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	token, err := a.Copy(ctx, f, transfer(2, s.bind.Object.ID, uint32(len(data))), data)
	r := result{complete: true}
	if err != nil {
		r.status = -6
	} else {
		res := portal.Result{Value: uint64(len(data)), Parts: []portal.Part{{Kind: 2, Bytes: uint32(len(data)), Token: token}}}
		r.body, _ = res.MarshalBinary()
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	s.busy--
	if _, ok := e.pending[op]; ok {
		e.pending[op] = r
	}
}
