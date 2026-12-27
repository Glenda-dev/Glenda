// Package asyncfile binds one native application to a remote, read-only
// AsyncFileSystem. Local handles are never transferred as authority.
package asyncfile

import (
	"context"
	"encoding/binary"
	"errors"
	"glenda/services/network/portal"
	"io"
	"slices"
	"sync"
	"sync/atomic"
	"time"
)

var le = binary.LittleEndian

type Request struct {
	PID, TID, Serial uint64
	Method           uint32
	Payload          []byte
}
type Reply struct {
	Status          int64
	Business, Value uint64
	Payload         []byte
}

// Heap.Write must remain valid for the exact registered result range until
// asynchronous completion, independently of the B2 acceptance receipt.
type Heap interface {
	Read(offset uint64, dst []byte) error
	Write(offset uint64, src []byte) error
}
type Config struct {
	Local, Provider, PID, Epoch uint64
	Open                        func(context.Context, string) (io.ReaderAt, error)
	Revoke                      func(context.Context, uint64, uint64) error
	Log                         func(string, ...any)
	Faults                      bool
	// TransferMode selects staged copy, WRITE or READ.
	TransferMode uint16
	// FSHandles is the locally provisioned number of filesystem aliases.
	// A zero value selects the original single initial handle.
	FSHandles uint64
}
type Network interface {
	Association(uint64) *portal.Association
}
type Endpoint struct {
	catalog   atomic.Pointer[bindings]
	issue     sync.Mutex
	trace     bool
	cfg       Config
	network   Network
	serial    atomic.Uint64
	producer  sync.Mutex
	mu        sync.Mutex
	current   *portal.Association
	bound     [5]uint64
	grants    [5]uint64
	portMoved bool
	owner     owner
	server    server
}

const (
	namespace uint64 = 1 << 56
	fs               = 1
	file             = 2
	memory           = 3
	event            = 4
)

var protocols = [5]string{"", "glenda.io.AsyncFileSystem@1.0.0", "glenda.io.AsyncFile@1.0.0", "glenda.memory.Memory@1.0.0", "glenda.event.Port@1.0.0"}
var methods = [5][]uint32{nil, {1}, {1, 5}, {3}, {10}}

func New(c Config) (*Endpoint, error) {
	trace := c.FSHandles != 0
	if c.FSHandles > 100000 {
		return nil, portal.ErrDenied
	}
	if c.FSHandles == 0 {
		c.FSHandles = 1
	}
	if c.Local != 1 && c.Local != c.Provider || c.Provider <= 1 || c.PID <= 1 || c.Epoch == 0 || c.TransferMode > 3 || c.Local == c.Provider && c.Open == nil {
		return nil, portal.ErrDenied
	}
	if c.TransferMode == 0 {
		c.TransferMode = 1
	}
	if c.Log == nil {
		c.Log = func(string, ...any) {}
	}
	return &Endpoint{cfg: c, trace: trace}, nil
}
func (e *Endpoint) Attach(n Network) { e.mu.Lock(); e.network = n; e.mu.Unlock() }
func (e *Endpoint) link() *portal.Association {
	to := e.cfg.Provider
	if e.cfg.Local != 1 {
		to = 1
	}
	e.mu.Lock()
	n := e.network
	e.mu.Unlock()
	if n == nil {
		return nil
	}
	a := n.Association(to)
	if a == nil || a.RecoveryOnly() || a.Self().Node != e.cfg.Local || a.Peer().Node != to || !e.provision(a) {
		return nil
	}
	return a
}
func (e *Endpoint) operation(serial uint64) portal.Op {
	return portal.Op{Epoch: e.cfg.Epoch, Serial: serial}
}
func (e *Endpoint) internal() portal.Op { return e.operation(namespace + e.serial.Add(1)) }
func (e *Endpoint) ceiling(client, provider portal.Peer, k int) portal.Binding {
	issuer := provider.Boot
	if k == event || k == memory {
		issuer = client.Boot
	}
	return portal.Binding{
		Actor: portal.ID{Issuer: client.Boot, Serial: e.cfg.PID}, Partition: portal.ID{Issuer: client.Boot, Serial: namespace + 8},
		Branch: portal.ID{Issuer: issuer, Serial: namespace + uint64(k)}, BranchGen: e.cfg.Epoch,
		Object: portal.Ref{ID: portal.ID{Issuer: issuer, Serial: namespace + 16 + uint64(k)}}, OwnerGen: 1, Protocol: protocols[k], Methods: methods[k],
	}
}
func (e *Endpoint) session(a *portal.Association, k int) (uint64, uint64) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if a == nil || a != e.current {
		return 0, 0
	}
	return e.bound[k], e.grants[k]
}
func (e *Endpoint) start(a *portal.Association) {
	if e.current != a {
		e.current = a
		e.bound = [5]uint64{}
		e.grants = [5]uint64{}
	}
}
func (e *Endpoint) bind(ctx context.Context, a *portal.Association, k int) error {
	if sid, _ := e.session(a, k); sid != 0 {
		return nil
	}
	b, err := e.binding(a, k).MarshalBinary()
	if err != nil {
		return err
	}
	var start time.Time
	if e.trace {
		start = time.Now()
	}
	f, err := rpc(ctx, a, portal.ControlLane, portal.Frame{Kind: portal.Bind, Internal: true, Op: e.internal(), Body: b})
	if err != nil {
		return err
	}
	if len(f.Body) != 8 || !ours(le.Uint64(f.Body)) {
		return portal.ErrProtocol
	}
	if e.trace {
		e.cfg.Log("GLENDA:HANDLES bind node=%d protocol=%d elapsed_ns=%d", e.cfg.Local, k, time.Since(start).Nanoseconds())
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	e.start(a)
	e.bound[k] = le.Uint64(f.Body)
	return nil
}
func ours(sid uint64) bool { return sid >= namespace && sid < namespace*2 }
func belongs(f portal.Frame) bool {
	if f.Kind != portal.Bind {
		return ours(f.SID)
	}
	b, err := portal.ParseBinding(f.Body)
	return err == nil && slices.Contains(protocols[1:], b.Protocol)
}
func rpc(ctx context.Context, a *portal.Association, lane uint8, f portal.Frame) (portal.Frame, error) {
	f.Remaining = portal.Unlimited
	r, err := a.Call(ctx, lane, f)
	if err != nil {
		return portal.Frame{}, err
	}
	if r.Status != 0 {
		return portal.Frame{}, portal.RemoteError(r.Status)
	}
	return r, nil
}
func (e *Endpoint) Configure(base portal.Config) portal.Config {
	c := base
	c.Classify = func(p portal.Peer, id uint8, f portal.Frame) portal.Class {
		if !belongs(f) {
			if base.Classify != nil {
				return base.Classify(p, id, f)
			}
			return portal.Deny
		}
		if id == portal.BusinessLane {
			return portal.New
		}
		switch f.Kind {
		case portal.Bind:
			return portal.New
		case portal.Claim, portal.Check, portal.Unbind:
			return portal.Progress
		case portal.Invoke:
			if f.Method == 10 {
				return portal.Progress
			}
		}
		return portal.Deny
	}
	c.Authorize = func(p portal.Peer, f portal.Frame, r portal.Transfer) bool {
		if !ours(f.SID) {
			return base.Authorize != nil && base.Authorize(p, f, r)
		}
		a := e.link()
		if a == nil || p != a.Peer() || r.Index != 0 || r.Mode != e.cfg.TransferMode {
			return false
		}
		e.mu.Lock()
		defer e.mu.Unlock()
		if a != e.current {
			return false
		}
		if e.cfg.Local == 1 {
			return f.SID == e.grants[memory] && (e.owner.phase == 1 || e.owner.phase == 2) && e.owner.lease != nil && f.Op == e.operation(2) && r.Purpose == 3 && r.Context == e.binding(a, memory).Object.ID && r.Bytes <= e.owner.count
		}
		return f.SID == e.grants[fs] && f.Op == e.operation(1) && r.Purpose == 1 && r.Context == e.binding(a, fs).Object.ID && r.Bytes == 6
	}
	c.Handle = func(ctx context.Context, p portal.Peer, id uint8, f portal.Frame) ([]byte, int32) {
		if !belongs(f) {
			if base.Handle != nil {
				return base.Handle(ctx, p, id, f)
			}
			return nil, -17
		}
		a := e.link()
		if a == nil || p != a.Peer() {
			return nil, -5
		}
		if f.Kind == portal.Bind {
			return e.accept(a, f)
		}
		if f.Op.Epoch != e.cfg.Epoch {
			return nil, -6
		}
		if e.cfg.Local == 1 {
			return e.complete(a, f)
		}
		return e.serve(ctx, a, f)
	}
	return c
}
func (e *Endpoint) accept(a *portal.Association, f portal.Frame) ([]byte, int32) {
	b, err := portal.ParseBinding(f.Body)
	if err != nil || !f.Internal || f.Op.Epoch != e.cfg.Epoch {
		return nil, -7
	}
	k := slices.Index(protocols[:], b.Protocol)
	if k <= 0 || e.cfg.Local == 1 && k < 3 {
		return nil, -5
	}
	expected, _ := e.binding(a, k).MarshalBinary()
	if !slices.Equal(expected, f.Body) {
		return nil, -5
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	if k == file && e.server.reader == nil {
		return nil, -5
	}
	e.start(a)
	if e.grants[k] == 0 {
		e.grants[k] = namespace + e.serial.Add(1)*16 + uint64(k)
	}
	return le.AppendUint64(nil, e.grants[k]), 0
}
func failure(err error) Reply {
	var status portal.RemoteError
	if errors.As(err, &status) {
		return Reply{Status: int64(status)}
	}
	return Reply{Status: -20}
}
