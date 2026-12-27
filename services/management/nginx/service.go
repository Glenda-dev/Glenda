// Package nginx connects the native Unix services used by a single worker
// to the shared file and TCP providers. HTTP and thread scheduling remain
// entirely in the original native program.
package nginx

import (
	"context"
	"encoding/binary"
	"errors"
	"io"
	"io/fs"
	"net"
	"net/netip"
	"sync"
	"sync/atomic"
	"time"

	"glenda/services/network/network/stream"
	"glenda/services/network/portal"
)

const (
	Clock       = 4
	Files       = 5
	Wait        = 8
	Socket      = 9
	FirstFD     = 128
	maximum     = 128 << 10
	invalid     = 22
	denied      = 13
	badfd       = 9
	unsupported = 38
	again       = 11
)

var le = binary.LittleEndian

type Memory interface {
	ReadAt(va uint64, dst []byte) error
	WriteAt(va uint64, src []byte) error
	PollLocal(fd int32, mask uint32) (uint32, error)
	Key(va uint64) (uint64, error)
	ForwardLocal() error
}
type Request struct {
	Ticket, PID, TID, Handle uint64
	Method                   uint32
	Payload                  []byte
}
type Reply struct {
	Business, Value uint64
	Forwarded       bool
	Payload         []byte
}
type Network interface {
	Association(uint64) *portal.Association
}
type Streams interface {
	Accept(context.Context, uint32) (uint64, error)
	Peer(context.Context, uint64) (netip.AddrPort, error)
	Send(context.Context, uint64, []byte) (int, error)
	Receive(context.Context, uint64, uint32, []byte) (int, error)
	Poll(context.Context, uint64, uint32) (uint32, error)
	Shutdown(context.Context, uint64, uint32) error
	Close(context.Context, uint64) error
	SetNoDelay(context.Context, uint64, bool) error
}
type Config struct {
	Monotonic                      func() (uint64, bool)
	Local, Machine, Master, Worker uint64
	ReplayMaps                     bool
	WaitResult                     func(tid, offset uint64, b []byte) error
	Peer                           func(node uint64) uint64
	LoadWord                       func(uint64) (uint32, error)
	Admit                          func() bool
	Log                            func(string, ...any)
}
type Service struct {
	closed    atomic.Bool
	cfg       Config
	network   Network
	serial    atomic.Uint64
	authority authority
	remote    transport
	localMu   sync.Mutex
	local     map[int32]uint32
	vectors   [65]localVector
}
type identity struct{ pid, tid, h uint64 }
type operation struct {
	identity
	method uint32
	arg    [7]uint64
	in     []byte
	limit  uint32
	op     portal.Op
	sender uint64
}
type answer struct {
	code, value uint64
	out         []byte
}

func fail(code uint64) answer { return answer{code: code} }
func ok(v uint64) answer      { return answer{value: v} }
func ioerr(e error) answer {
	switch {
	case errors.Is(e, stream.ErrAgain):
		return fail(again)
	case errors.Is(e, fs.ErrNotExist):
		return fail(2)
	case errors.Is(e, fs.ErrPermission), errors.Is(e, portal.ErrDenied):
		return fail(denied)
	case errors.Is(e, net.ErrClosed):
		return fail(32)
	case errors.Is(e, context.DeadlineExceeded):
		return fail(110)
	case errors.Is(e, errors.ErrUnsupported):
		return fail(92)
	default:
		return fail(5)
	}
}
func New(c Config) (*Service, error) {
	if c.Local != 1 && c.Local != 2 || c.Admit == nil || c.Master < 2 || c.Worker <= c.Master || c.Worker > 62 || c.Machine != 62 && c.Machine != 183 && c.Machine != 243 && c.Machine != 258 {
		return nil, portal.ErrDenied
	}
	if c.Log == nil {
		c.Log = func(string, ...any) {}
	}
	s := &Service{cfg: c, local: make(map[int32]uint32)}
	s.authority = authority{cfg: c, fds: make(map[uint32]*descriptor), words: make(map[uint64][]*waiter)}
	if c.Local == 2 {
		s.authority.clock.origin = time.Now()
	}
	return s, nil
}
func (s *Service) Attach(n Network) { s.network = n }
func (s *Service) Provide(root fs.FS, tcp Streams) error {
	if s.cfg.Local != 2 || root == nil || tcp == nil {
		return portal.ErrDenied
	}
	a := &s.authority
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.fs != nil {
		return portal.ErrDuplicate
	}
	a.fs = root
	a.tcp = tcp
	s.remote.ready.Store(true)
	return nil
}

type kind int

const (
	file kind = iota + 1
	listener
	conn
	event
	epoll
	pipe
	datagram
)

type descriptor struct {
	closed           bool
	end              *queueEnd
	epollOwner       uint64
	capped, frozen   bool
	tail             []byte
	tailAt           int64
	tailSocket       uint64
	sent             uint64
	kind             kind
	id, object       uint64
	flags            uint32
	address          netip.AddrPort
	bound, listening bool
	options          map[uint64]uint32
	counter, edge    uint64
	spaceEdge        uint64
	watches          map[watchKey]*watch
	tracker          *watchTracker
	path             string
	handle           fs.File
	info             fs.FileInfo
	inode            uint64
	offset           int64
}
type authority struct {
	shared      *sharedWords
	traceCopies bool
	overlap     observation
	clock       timeDomain
	evacuating  bool
	pressure    pressure
	uncertain   atomic.Bool
	routes      [65]carrier
	waits       waitRegistry
	wordMu      sync.Mutex
	mu          sync.Mutex
	cfg         Config
	fs          fs.FS
	tcp         Streams
	fds         map[uint32]*descriptor
	cloexec     [64]bool
	objects     uint64
	words       map[uint64][]*waiter
}

func (a *authority) install(d *descriptor) answer {
	for i := uint32(FirstFD); i < FirstFD+64; i++ {
		if a.fds[i] == nil {
			a.objects++
			d.object = a.objects
			a.fds[i] = d
			a.cloexec[i-FirstFD] = d.flags&0x80000 != 0
			d.flags &^= 0x80000
			return ok(uint64(i))
		}
	}
	return fail(24)
}
func (c Config) thread(k identity) bool {
	return k.pid == c.Master && k.tid == c.Master || k.pid == c.Worker && k.tid >= c.Worker && k.tid <= c.Worker+2 && k.tid <= 64
}
func (a *authority) execute(ctx context.Context, q operation) answer {
	// Additional local children have no Portal binding on A.
	if !a.cfg.thread(q.identity) && !(q.sender == 2 && q.pid == a.cfg.Worker && q.tid > a.cfg.Worker+2 && q.tid <= 64 && a.localWorker()) {
		return fail(denied)
	}
	route := &a.routes[q.tid]
	if !route.enter(q.sender) {
		return fail(denied)
	}
	defer route.leave()
	if !a.observeIO(ctx, q) {
		return fail(110)
	}
	if q.h == Clock {
		return a.readTime(q)
	}
	if q.h >= wordHandle {
		return a.waitCall(ctx, q)
	}
	if q.h == Wait && q.method == 7 {
		return a.futex(ctx, q)
	}
	if q.h == Wait && q.method == 6 {
		return a.wait(ctx, q)
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.uncertain.Load() {
		return fail(5)
	}
	if a.fs == nil || a.tcp == nil {
		return fail(again)
	}
	if q.h == Wait && q.method == 1 {
		return a.makePipe(q)
	}
	if q.h == Wait && (q.method == 2 || q.method == 3) {
		return a.pollNow(ctx, q)
	}
	fd := uint32(q.arg[0])
	d := a.fds[fd]
	if d != nil && (d.end != nil && d.end.owner != q.pid || d.epollOwner != 0 && d.epollOwner != q.pid) {
		return fail(denied)
	}
	switch q.h {
	case Files:
		return a.files(ctx, q, d)
	case Socket:
		return a.socket(ctx, q, d)
	case Wait:
		return a.events(q, d)
	}
	return fail(unsupported)
}
func (a *authority) close(ctx context.Context, fd uint32, d *descriptor) answer {
	delete(a.fds, fd)
	a.cloexec[fd-FirstFD] = false
	for _, other := range a.fds {
		if other == d {
			return ok(0)
		}
	}
	d.closed = true
	// Aliases keep registrations alive even after the original number is reused.
	for _, x := range a.fds {
		for key := range x.watches {
			if key.open == d {
				delete(x.watches, key)
			}
		}
	}
	var err error
	if d.end != nil {
		err = d.end.queue.CloseEnd(d.end.writer)
		if d.kind == datagram && err == nil {
			err = d.end.peer.end.queue.CloseEnd(true)
		}
		d.end.peer.edge++
	}
	if d.kind == conn {
		err = a.tcp.Close(ctx, d.id)
		if err == nil && a.evacuating && d != a.pressure.first && d.sent >= 65537 {
			a.pressure.second = d.id
		}
	}
	if d.handle != nil {
		err = d.handle.Close()
	}
	if err != nil {
		return ioerr(err)
	}
	return ok(0)
}
func bound(n uint64) uint32 { return uint32(min(n, maximum)) }
func data(b []byte, n int, e error) answer {
	if n < 0 || n > len(b) {
		return fail(5)
	}
	if n == 0 && e != nil && e != io.EOF {
		return ioerr(e)
	}
	return answer{value: uint64(n), out: b[:n]}
}
func delay(ctx context.Context, d time.Duration) error {
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-time.After(d):
		return nil
	}
}
