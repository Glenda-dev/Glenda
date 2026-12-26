package stream

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"net"
	"slices"
	"strings"
	"sync/atomic"
	"time"

	"glenda/services/management/control"
	"glenda/services/management/system/cluster"
	"glenda/services/management/system/node"
	"glenda/services/network/portal"
)

// Exercise is the small native Go HTTP workload. No HTTP parser or responder
// runs on C, and the provider never reconnects the client's TCP connection.
type Exercise struct {
	self                uint64
	ep                  *Endpoint
	logf                func(string, ...any)
	released, inherited atomic.Uint64
	providerOnly        atomic.Bool
}

func NewExercise(self uint64, listener net.Listener, logf func(string, ...any)) (*Exercise, error) {
	if self < 1 || self > 3 || (self == 3) != (listener != nil) {
		return nil, portal.ErrDenied
	}
	if logf == nil {
		logf = func(string, ...any) {}
	}
	x := &Exercise{self: self, logf: logf}
	e, err := New(Config{Listener: listener, Authorize: x.authorize, Assign: x.assign})
	if err != nil {
		return nil, err
	}
	x.ep = e
	return x, nil
}

// ProviderOnly selects the topology in which only B is authorized to
// bind C. Call before Attach on all participants. It cannot waive the
// provider's check for remaining A sessions or foreign socket owners.
func (x *Exercise) ProviderOnly() {
	if x.ep.node.Load() != nil {
		panic("provider topology already attached")
	}
	x.providerOnly.Store(true)
}
func (x *Exercise) Close() error                            { return x.ep.Close() }
func (x *Exercise) Configure(c portal.Config) portal.Config { return x.ep.Configure(c) }
func (x *Exercise) Attach(n *node.Node)                     { x.ep.Attach(n) }
func (x *Exercise) peer(id uint64) portal.Peer {
	n := x.ep.node.Load()
	if n == nil {
		return portal.Peer{}
	}
	r, ok := n.View().Lookup(id)
	if !ok || r.State != cluster.Allowed {
		return portal.Peer{}
	}
	return portal.Peer{Node: id, Boot: r.Boot}
}
func (x *Exercise) binding(id uint64) portal.Binding {
	c := x.peer(3)
	a := x.peer(id)
	return portal.Binding{
		Actor: portal.ID{Issuer: a.Boot, Serial: 6}, Partition: portal.ID{Issuer: c.Boot, Serial: 2},
		Object: portal.Ref{ID: portal.ID{Issuer: c.Boot, Serial: 4}}, OwnerGen: 1,
		Branch: portal.ID{Issuer: c.Boot, Serial: 10 + id}, BranchGen: 1, Protocol: Protocol,
		Methods: []uint32{1, 2, 3, 4, 5, 6, 7, 8, 9},
	}
}
func (x *Exercise) authorize(p portal.Peer, b portal.Binding, m uint32) bool {
	if p.Boot == 0 || p != x.peer(p.Node) {
		return false
	}
	id := x.self
	if id == 3 {
		id = p.Node
	} else if p.Node != 3 {
		return false
	}
	if id != 1 && id != 2 || m > 9 || x.providerOnly.Load() && (id != 2 || m == 7) {
		return false
	}
	want, err := x.binding(id).MarshalBinary()
	if err != nil {
		return false
	}
	got, err := b.MarshalBinary()
	return err == nil && slices.Equal(got, want)
}
func (x *Exercise) assign(from, to portal.Peer, id uint64) bool {
	return !x.providerOnly.Load() && id != 0 && from == x.peer(1) && to == x.peer(2) && x.ep.node.Load().Status().Valid
}
func (x *Exercise) Bind(ctx context.Context) (*Client, error) {
	if x.self == 3 {
		return nil, portal.ErrDenied
	}
	return x.ep.Bind(ctx, 3, x.binding(x.self))
}
func (x *Exercise) Run(ctx context.Context) error {
	n := x.ep.node.Load()
	if n == nil {
		return portal.ErrClosed
	}
	if err := n.WaitFresh(ctx); err != nil {
		return err
	}
	if x.self == 3 {
		x.logf("GLENDA:TCP C listening port=8080")
		return nil
	}
	c, err := x.Bind(ctx)
	if err != nil {
		return fmt.Errorf("stream bind: %w", err)
	}
	defer c.Unbind(ctx)
	if x.self == 1 {
		id, err := c.Accept(ctx, 0)
		if err != nil {
			return err
		}
		if err = respond(ctx, c, id, "/first", "Glenda-A\n", true); err != nil {
			return err
		}
		if err = c.Assign(ctx, id, x.peer(2)); err != nil {
			return fmt.Errorf("assign: %w", err)
		}
		if _, err = c.Poll(ctx, id, Readable); err != portal.RemoteError(-5) {
			return fmt.Errorf("old assignment still usable: %v", err)
		}
		x.released.Store(id)
		x.logf("GLENDA:TCP A released sub=%d", id)
		return nil
	}
	id, err := c.Accept(ctx, Inherited)
	if err != nil {
		return err
	}
	x.inherited.Store(id)
	x.logf("GLENDA:TCP B inherited sub=%d", id)
	for n.Association(1) != nil {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(50 * time.Millisecond):
		}
	}
	if err = n.WaitFresh(ctx); err != nil {
		return err
	}
	if err = respond(ctx, c, id, "/next", "Glenda-B\n", false); err != nil {
		return err
	}
	if err = c.Close(ctx, id); err != nil {
		return err
	}
	fresh, err := c.Accept(ctx, 0)
	if err != nil {
		return err
	}
	if fresh == id {
		return portal.ErrProtocol
	}
	if err = respond(ctx, c, fresh, "/new", "Glenda-new\n", false); err != nil {
		return err
	}
	if err = c.Close(ctx, fresh); err != nil {
		return err
	}
	x.logf("GLENDA:TCP B complete old=%d new=%d", id, fresh)
	return nil
}

// Peek and consume exactly one HTTP header. Pipelined bytes stay in C's
// receive queue until the new worker reads them. Only a bodyless GET is
// admitted in this exercise.
func respond(ctx context.Context, c *Client, id uint64, path, body string, keep bool) error {
	buf := make([]byte, 8192)
	var count int
	for {
		n, err := c.Receive(ctx, id, Peek, buf)
		if err != nil {
			return fmt.Errorf("%s peek: %w", path, err)
		}
		end := bytes.Index(buf[:n], []byte("\r\n\r\n"))
		if end >= 0 {
			count = end + 4
			break
		}
		if n == len(buf) {
			return portal.ErrProtocol
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(5 * time.Millisecond):
		}
	}
	saved := slices.Clone(buf[:count])
	n, err := c.Receive(ctx, id, WaitAll, buf[:count])
	if err != nil || n != count || !bytes.Equal(saved, buf[:count]) {
		return io.ErrUnexpectedEOF
	}
	lines := strings.Split(string(saved), "\r\n")
	if lines[0] != "GET "+path+" HTTP/1.1" {
		return portal.ErrProtocol
	}
	for _, line := range lines[1:] {
		k, v, ok := strings.Cut(line, ":")
		if line != "" && !ok || strings.EqualFold(k, "Transfer-Encoding") || strings.EqualFold(k, "Content-Length") && strings.TrimSpace(v) != "0" {
			return portal.ErrProtocol
		}
	}
	conn := "close"
	if keep {
		conn = "keep-alive"
	}
	out := []byte(fmt.Sprintf("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %d\r\nConnection: %s\r\n\r\n%s", len(body), conn, body))
	for len(out) > 0 {
		n, err = c.Send(ctx, id, out)
		if err != nil {
			return err
		}
		if n == 0 {
			return io.ErrShortWrite
		}
		out = out[n:]
	}
	return nil
}

func (x *Exercise) CloseGate(source control.Peer, gate uint64) error {
	if source != control.Peer(x.peer(1)) || gate == 0 {
		return control.ErrDenied
	}
	e := x.ep
	e.mu.Lock()
	defer e.mu.Unlock()
	e.blocked = portal.Peer(source)
	e.g.notify()
	return nil
}
func (x *Exercise) Inventory(source control.Peer, gate uint64) (uint64, []control.Blocker, error) {
	e := x.ep
	e.mu.Lock()
	defer e.mu.Unlock()
	if gate == 0 || e.blocked != portal.Peer(source) {
		return 0, nil, control.ErrDenied
	}
	providerOnly := x.providerOnly.Load()
	pending := !providerOnly && (x.self == 1 && x.released.Load() == 0 || x.self == 2 && x.inherited.Load() == 0)
	if x.self == 3 {
		for _, s := range e.g.sockets {
			if s.owner == e.blocked || s.assigned || providerOnly && s.owner != x.peer(2) {
				pending = true
			}
		}
		for _, s := range e.sessions {
			if s.peer == e.blocked && (s.busy != 0 || !s.closed) {
				pending = true
			}
		}
	}
	if pending {
		return 1, []control.Blocker{{Object: control.Ref{ID: control.ID{Issuer: x.peer(3).Boot, Serial: 4}}, Owner: source, Family: control.Branch, Reason: control.Participants, Generation: 1}}, nil
	}
	return 2, nil, nil
}

// Review checks the local departing worker. The system census independently
// gathers the provider and target reports via Register and methods 40–42.
func (x *Exercise) Review(ctx context.Context) error {
	if x.self != 1 || !x.providerOnly.Load() && x.released.Load() == 0 {
		return control.ErrAgain
	}
	return x.ep.node.Load().WaitFresh(ctx)
}
