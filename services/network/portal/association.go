package portal

import (
	"context"
	"crypto/tls"
	"errors"
	"net"
	"sync"
	"time"
)

// Association is scoped to two verified boot instances. It does not retry
// calls or transfer session IDs to a replacement connection.
type Association struct {
	inbound  receiver
	cfg      Config
	lanes    [3]*lane
	ctx      context.Context
	cancel   context.CancelFunc
	once     sync.Once
	recovery bool
	version  uint64
}
type lane struct {
	id                 uint8
	a                  *Association
	raw                net.Conn
	tls                *tls.Conn
	rc                 QueuePair
	peer               Credits
	writer             chan struct{}
	mu                 sync.Mutex
	outSeq, inSeq      uint64
	outgoing, incoming budget
	pending            map[uint64]*pending
}
type pending struct {
	request Frame
	class   Class
	answer  chan Frame
}
type budget struct{ normal, progress, member int }

func (b *budget) admit(c Credits, lane uint8, class Class, kind uint16) bool {
	switch {
	case lane == BusinessLane:
		if b.normal >= int(c.Normal) {
			return false
		}
		b.normal++
	case class == Member:
		reserve := 0
		if kind == Bulk {
			reserve = 1
		}
		if b.member >= int(c.Member)-reserve {
			return false
		}
		b.member++
	default:
		reserve := 0
		if class == New {
			reserve = 1
		}
		if b.progress >= int(c.Progress)-reserve {
			return false
		}
		b.progress++
	}
	return true
}
func (b *budget) release(id uint8, class Class) {
	if id == BusinessLane {
		b.normal--
	} else if class == Member {
		b.member--
	} else {
		b.progress--
	}
}
func (a *Association) client() bool          { return a.cfg.Self.Node < a.cfg.Remote.Node }
func (a *Association) Self() Peer            { return a.cfg.Self }
func (a *Association) Peer() Peer            { return a.cfg.Remote }
func (a *Association) MemberVersion() uint64 { return a.version }
func (a *Association) RecoveryOnly() bool    { return a.recovery }
func (a *Association) Done() <-chan struct{} { return a.ctx.Done() }

// SetPeerTimeout tunes the live control transport of this boot pair only.
// The TLS control socket remains open on RC and its closure also retires
// the QPs. Losing a transport conveys no membership or ownership decision.
func (a *Association) SetPeerTimeout(d time.Duration) error {
	if a.recovery {
		return ErrDenied
	}
	if a.ctx.Err() != nil {
		return ErrClosed
	}
	t, ok := a.lanes[ControlLane].raw.(interface{ SetPeerTimeout(time.Duration) error })
	if !ok {
		return errors.ErrUnsupported
	}
	return t.SetPeerTimeout(d)
}

func (a *Association) Close() error {
	a.once.Do(func() {
		a.cancel()
		for _, l := range a.lanes {
			if l != nil {
				l.raw.Close()
			}
		}
		for _, l := range a.lanes {
			if l != nil && l.rc != nil {
				l.rc.Close()
			}
		}
		a.unregister()
	})
	return nil
}

// Open consumes control. business is invoked only after authenticated
// control READY, and never for a recovery-only association. Both callbacks
// and the connection factory must respect cancellation.
func Open(ctx context.Context, cfg Config, control net.Conn, business func(context.Context) (net.Conn, error)) (*Association, error) {
	if control == nil {
		return nil, ErrProtocol
	}
	if err := cfg.init(); err != nil {
		control.Close()
		return nil, err
	}
	a := &Association{cfg: cfg}
	a.ctx, a.cancel = context.WithCancel(context.Background())
	open := func(id uint8, raw net.Conn, link [32]byte) ([32]byte, error) {
		l := &lane{id: id, a: a, raw: raw, writer: make(chan struct{}, 1), pending: make(map[uint64]*pending)}
		a.lanes[id] = l
		stop := context.AfterFunc(ctx, func() { raw.Close() })
		defer stop()
		return l.handshake(ctx, link)
	}
	if !a.register() {
		control.Close()
		a.cancel()
		return nil, ErrDuplicate
	}
	ok := false
	defer func() {
		if !ok {
			a.Close()
		}
	}()
	key, err := open(ControlLane, control, [32]byte{})
	if err != nil {
		return nil, err
	}
	if !a.recovery {
		if business == nil {
			return nil, ErrDenied
		}
		conn, err := business(ctx)
		if err != nil {
			return nil, err
		}
		if conn == nil {
			return nil, ErrProtocol
		}
		if _, err = open(BusinessLane, conn, key); err != nil {
			return nil, err
		}
	}
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	for _, l := range a.lanes {
		if l != nil {
			go l.read()
			if l.rc != nil {
				go func() { var b [1]byte; l.tls.Read(b[:]); a.Close() }()
			}
		}
	}
	ok = true
	return a, nil
}
func (l *lane) classify(f Frame) Class {
	c := l.a.cfg
	if c.Classify == nil {
		return Deny
	}
	class := c.Classify(c.Remote, l.id, f)
	if class == Deny || class > Member {
		return Deny
	}
	if l.a.recovery && class != Member {
		return Deny
	}
	if l.id == BusinessLane {
		if class == Member {
			return Deny
		}
		return class
	}
	switch f.Kind {
	case MemberMessage:
		if class != Member {
			return Deny
		}
	case Bulk:
		if !f.Internal || f.SID != 0 || class != Member {
			return Deny
		}
	case Invoke, Unbind, Check, Cancel, Claim:
		if class != Progress {
			return Deny
		}
	case Bind:
		if class != New {
			return Deny
		}
	case Control:
		if class == Member {
			return Deny
		}
	default:
		return Deny
	}
	return class
}
func (l *lane) write(f Frame) error {
	if l.rc == nil {
		return WriteFrame(l.tls, f)
	}
	b, err := f.MarshalBinary()
	if err != nil {
		return err
	}
	return l.rc.Send(b)
}
func (l *lane) receive() (Frame, error) {
	if l.rc == nil {
		return ReadFrame(l.tls)
	}
	b, err := l.rc.Receive()
	if err != nil {
		return Frame{}, err
	}
	return ParseFrame(b)
}

// Call reserves credit and a response slot before submitting. A caller
// abandoning its wait does not release either resource or cancel remote
// work. A failed attempt after submission must be reconciled by original Op.
func (a *Association) Call(ctx context.Context, id uint8, f Frame) (Frame, error) {
	start := time.Now()
	if !f.on(id) || f.Kind <= Ready || f.Reply || f.XID != 0 {
		return Frame{}, ErrProtocol
	}
	l := a.lanes[id]
	if l == nil {
		return Frame{}, ErrDenied
	}
	f.XID = 1
	if !f.valid() {
		return Frame{}, ErrProtocol
	}
	class := l.classify(f)
	if class == Deny {
		return Frame{}, ErrDenied
	}
	var wait <-chan time.Time
	if f.Remaining == 0 {
		select {
		case l.writer <- struct{}{}:
		default:
			return Frame{}, ErrCredit
		}
	} else {
		if f.Remaining <= 1<<63-1 {
			timer := time.NewTimer(time.Duration(f.Remaining))
			defer timer.Stop()
			wait = timer.C
		}
		select {
		case l.writer <- struct{}{}:
		case <-wait:
			return Frame{}, context.DeadlineExceeded
		case <-ctx.Done():
			return Frame{}, ctx.Err()
		case <-a.Done():
			return Frame{}, ErrClosed
		}
	}
	p, err := l.submit(ctx, f, class, start)
	<-l.writer
	if err != nil {
		return Frame{}, err
	}
	select {
	case r := <-p.answer:
		return r, nil
	case <-ctx.Done():
		return Frame{}, errors.Join(ctx.Err(), ErrUnknown)
	case <-wait:
		return Frame{}, errors.Join(context.DeadlineExceeded, ErrUnknown)
	case <-a.Done():
		select {
		case r := <-p.answer:
			return r, nil
		default:
			return Frame{}, ErrUnknown
		}
	}
}
func (l *lane) submit(ctx context.Context, f Frame, class Class, start time.Time) (*pending, error) {
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if l.a.ctx.Err() != nil {
		return nil, ErrClosed
	}
	if f.Remaining != 0 && f.Remaining != Unlimited {
		spent := uint64(time.Since(start))
		if spent >= f.Remaining {
			return nil, context.DeadlineExceeded
		}
		f.Remaining -= spent
	}
	l.mu.Lock()
	if l.outSeq == Unlimited || !l.outgoing.admit(l.peer, l.id, class, f.Kind) {
		l.mu.Unlock()
		return nil, ErrCredit
	}
	l.outSeq++
	f.XID = l.outSeq
	p := &pending{request: f, class: class, answer: make(chan Frame, 1)}
	p.request.Body = nil
	l.pending[f.XID] = p
	l.mu.Unlock()
	if err := l.write(f); err != nil {
		l.a.Close()
		return nil, errors.Join(err, ErrUnknown)
	}
	return p, nil
}
func (l *lane) read() {
	defer l.a.Close()
	for {
		f, err := l.receive()
		if err != nil || !f.on(l.id) || f.Kind <= Ready {
			return
		}
		if f.Reply {
			l.mu.Lock()
			p := l.pending[f.XID]
			if p == nil || !p.request.matches(f) {
				l.mu.Unlock()
				return
			}
			delete(l.pending, f.XID)
			l.outgoing.release(l.id, p.class)
			p.answer <- f
			l.mu.Unlock()
			continue
		}
		if f.XID != l.inSeq+1 {
			return
		}
		l.inSeq = f.XID
		class := l.classify(f)
		if class == Deny {
			if !l.respond(f, nil, -5, Deny) {
				return
			}
			continue
		}
		l.mu.Lock()
		admitted := l.incoming.admit(l.a.cfg.Credits, l.id, class, f.Kind)
		l.mu.Unlock()
		if !admitted {
			if !l.respond(f, nil, -11, Deny) {
				return
			}
			continue
		}
		go l.handle(f, class)
	}
}
func (l *lane) handle(f Frame, class Class) {
	ctx := l.a.ctx
	if f.Remaining != 0 && f.Remaining <= 1<<63-1 {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, time.Duration(f.Remaining))
		defer cancel()
	}
	var body []byte
	status := int32(-17)
	if f.Kind == Bulk {
		body, status = l.a.bulk(l.id, f)
	} else if (f.Kind == MemberMessage || f.Kind == Control) && l.a.cfg.Command != nil {
		body, status = l.a.handleCommand(ctx, f)
	} else if l.a.cfg.Handle != nil {
		body, status = l.a.cfg.Handle(ctx, l.a.Peer(), l.id, f)
	}
	if !l.respond(f, body, status, class) {
		l.a.Close()
	}
}
func (l *lane) respond(f Frame, body []byte, status int32, class Class) bool {
	f.Body, f.Status, f.Reply, f.Remaining = body, status, true, 0
	select {
	case l.writer <- struct{}{}:
	case <-l.a.Done():
		return false
	}
	if class != Deny {
		l.mu.Lock()
		l.incoming.release(l.id, class)
		l.mu.Unlock()
	}
	err := l.write(f)
	<-l.writer
	return err == nil
}
