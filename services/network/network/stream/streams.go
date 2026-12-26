// Package stream hosts the stream-group endpoint of the network service.
// Only this provider owns the real TCP listener, connections and receive
// queues. A subnumber selects a socket within a previously authorized group.
package stream

import (
	"context"
	"io"
	"net"
	"sync"

	"glenda/services/network/portal"
)

const (
	Nonblock  uint32 = 1
	Inherited uint32 = 2
	Peek      uint32 = 2
	WaitAll   uint32 = 4
	Readable  uint32 = 1
	Writable  uint32 = 2
	Hangup    uint32 = 4
	MaxBytes         = 128 << 10
)
const (
	invalid int64 = iota + 1
	closed
	failure
	exhausted
	again
	unsupported
)

type socket struct {
	raw                       net.Conn
	owner                     portal.Peer
	assigned                  bool
	pending                   int
	mu                        sync.Mutex
	send                      sync.Mutex
	data                      []byte
	eof, stopped, writeClosed bool
	readErr                   error
	changed                   chan struct{}
}

func (s *socket) signal() { close(s.changed); s.changed = make(chan struct{}) }

// A bounded receive queue keeps already-fetched bytes on C through transfer.
// Backpressure reaches the TCP stack when no more bytes fit.
func (s *socket) pump() {
	buf := make([]byte, 16384)
	for {
		s.mu.Lock()
		if s.stopped || s.eof {
			s.mu.Unlock()
			return
		}
		space := MaxBytes - len(s.data)
		if space == 0 {
			wait := s.changed
			s.mu.Unlock()
			<-wait
			continue
		}
		s.mu.Unlock()
		n, err := s.raw.Read(buf[:min(space, len(buf))])
		s.mu.Lock()
		if !s.stopped {
			s.data = append(s.data, buf[:n]...)
			if err != nil || n == 0 {
				s.eof = true
				if err != io.EOF {
					s.readErr = err
				}
			}
		}
		s.signal()
		s.mu.Unlock()
		if err != nil || n == 0 {
			return
		}
	}
}
func (s *socket) receive(ctx context.Context, count int, flags uint32) ([]byte, int64) {
	if flags&^(Nonblock|Peek|WaitAll) != 0 {
		return nil, invalid
	}
	for {
		s.mu.Lock()
		n := min(count, len(s.data))
		if n > 0 && (flags&WaitAll == 0 || n == count || s.eof || flags&Nonblock != 0 || ctx.Err() != nil) {
			out := append([]byte(nil), s.data[:n]...)
			if flags&Peek == 0 {
				s.data = s.data[n:]
				s.signal()
			}
			s.mu.Unlock()
			return out, 0
		}
		if s.eof || s.stopped {
			err := s.readErr
			s.mu.Unlock()
			if err != nil {
				return nil, failure
			}
			return nil, 0
		}
		wake := s.changed
		s.mu.Unlock()
		if flags&Nonblock != 0 || ctx.Err() != nil {
			return nil, again
		}
		select {
		case <-wake:
		case <-ctx.Done():
		}
	}
}

// Nonblocking is optional for providers. TryWrite returns (0, nil)
// when no bytes fit. Writable must ask the real endpoint for capacity.
type Nonblocking interface {
	TryWrite([]byte) (int, error)
	Writable() bool
}

func (s *socket) write(b []byte, nonblock bool) (uint64, int64) {
	if nonblock {
		if !s.send.TryLock() {
			return 0, again
		}
	} else {
		s.send.Lock()
	}
	defer s.send.Unlock()
	s.mu.Lock()
	stop := s.writeClosed || s.stopped
	s.mu.Unlock()
	if stop {
		return 0, closed
	}
	var n int
	var err error
	if nonblock {
		w, ok := s.raw.(Nonblocking)
		if !ok {
			return 0, unsupported
		}
		n, err = w.TryWrite(b)
	} else {
		n, err = s.raw.Write(b)
	}
	if n < 0 || n > len(b) {
		return 0, failure
	}
	if n > 0 {
		return uint64(n), 0
	}
	if err != nil {
		return 0, failure
	}
	return 0, again
}
func (s *socket) poll(mask uint32) uint64 {
	s.mu.Lock()
	defer s.mu.Unlock()
	var flags uint32
	if len(s.data) > 0 || s.eof {
		flags |= Readable
	}
	if mask&Writable != 0 && !s.stopped && !s.writeClosed && s.send.TryLock() {
		if w, ok := s.raw.(Nonblocking); ok && w.Writable() {
			flags |= Writable
		}
		s.send.Unlock()
	}
	if s.eof || s.stopped {
		flags |= Hangup
	}
	return uint64(flags & mask)
}
func (s *socket) shutdown(how uint32) int64 {
	if how > 2 {
		return invalid
	}
	s.mu.Lock()
	if how != 1 {
		s.eof = true
		s.data = nil
	}
	if how != 0 {
		s.writeClosed = true
	}
	s.signal()
	s.mu.Unlock()
	if how != 1 {
		if c, ok := s.raw.(interface{ CloseRead() error }); ok {
			if c.CloseRead() != nil {
				return failure
			}
		}
	}
	if how != 0 {
		if c, ok := s.raw.(interface{ CloseWrite() error }); ok {
			if c.CloseWrite() != nil {
				return failure
			}
		} else {
			return failure
		}
	}
	return 0
}
func (s *socket) stop() {
	s.mu.Lock()
	s.stopped = true
	s.eof = true
	s.data = nil
	s.signal()
	s.mu.Unlock()
	s.raw.Close()
}

type group struct {
	listener net.Listener
	next     uint64
	sockets  map[uint64]*socket
	waiting  []net.Conn
	wake     chan struct{}
	done     bool
}

func (g *group) notify() { close(g.wake); g.wake = make(chan struct{}) }

func (e *Endpoint) acceptLoop() {
	g := &e.g
	for {
		e.mu.Lock()
		if g.done {
			e.mu.Unlock()
			return
		}
		if len(g.waiting) >= 16 {
			wake := g.wake
			e.mu.Unlock()
			<-wake
			continue
		}
		e.mu.Unlock()
		c, err := g.listener.Accept()
		e.mu.Lock()
		if err != nil || g.done {
			g.done = true
			g.notify()
			e.mu.Unlock()
			if c != nil {
				c.Close()
			}
			return
		}
		g.waiting = append(g.waiting, c)
		g.notify()
		e.mu.Unlock()
	}
}

func (e *Endpoint) accept(ctx context.Context, p portal.Peer, flags uint32) (uint64, int64) {
	if flags&^(Inherited|Nonblock) != 0 {
		return 0, invalid
	}
	g := &e.g
	for {
		e.mu.Lock()
		if g.done || e.blocked == p {
			e.mu.Unlock()
			return 0, closed
		}
		if flags&Inherited != 0 {
			var first uint64
			for id, s := range g.sockets {
				if s.assigned && s.owner == p && (first == 0 || id < first) {
					first = id
				}
			}
			if first != 0 {
				g.sockets[first].assigned = false
				e.mu.Unlock()
				return first, 0
			}
		} else if len(g.waiting) > 0 {
			if len(g.sockets) >= 1024 || g.next == ^uint64(0) {
				e.mu.Unlock()
				return 0, exhausted
			}
			c := g.waiting[0]
			g.waiting[0] = nil
			g.waiting = g.waiting[1:]
			g.next++
			id := g.next
			s := &socket{raw: c, owner: p, changed: make(chan struct{})}
			g.sockets[id] = s
			g.notify()
			e.mu.Unlock()
			go s.pump()
			return id, 0
		}
		wake := g.wake
		e.mu.Unlock()
		if flags&Nonblock != 0 {
			return 0, again
		}
		select {
		case <-wake:
		case <-ctx.Done():
			return 0, again
		}
	}
}
