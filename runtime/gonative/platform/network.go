//go:build glenda

package platform

import (
	"context"
	"io"
	"net"
	"os"
	"runtime"
	"sync"
	"syscall"
	"time"
	"unsafe"
)

const subnet = 0x0a410000
const firstPort = 16000

// Native TCP option 4 uses whole seconds. It enables probes at one third
// of the timeout, including when the application is using a separate RC QP.
const defaultPeerTimeout = 9 * time.Second

// Network owns a listener for each remote node and lane. A new connection
// still needs TLS and verified peer credentials even on this isolated link.
type Network struct {
	local     uint64
	listeners [4][3]uintptr
}

//go:nosplit
func socket(op, handle, arg, ptr uintptr) (uintptr, error) {
	return invoke(0x100+op, handle, arg, ptr, 0)
}

func NewNetwork(local uint64) (*Network, error) {
	if local == 0 || local > 3 {
		return nil, syscall.EINVAL
	}
	if _, err := socket(15, 0, 0, 0); err != nil {
		return nil, err
	}
	n := &Network{local: local}
	for from := uint64(1); from < local; from++ {
		for lane := uint8(1); lane < 3; lane++ {
			h, err := listen(local, port(from, lane))
			if err != nil {
				n.Close()
				return nil, err
			}
			n.listeners[from][lane] = h
		}
	}
	return n, nil
}

func (n *Network) Close() {
	for _, peers := range n.listeners {
		for _, h := range peers {
			if h != 0 {
				socket(2, h, 0, 0)
			}
		}
	}
	n.listeners = [4][3]uintptr{}
}

func port(from uint64, lane uint8) uintptr     { return firstPort + uintptr(from-1)*2 + uintptr(lane) }
func endpoint(id uint64, port uintptr) uintptr { return uintptr(subnet+id)<<16 | port }
func tcpAddr(peer uintptr) *net.TCPAddr {
	ip := uint32(peer >> 16)
	return &net.TCPAddr{IP: net.IPv4(byte(ip>>24), byte(ip>>16), byte(ip>>8), byte(ip)), Port: int(peer & 65535)}
}
func listen(local uint64, port uintptr) (uintptr, error) {
	h, err := socket(1, 1, 0, 0)
	if err != nil {
		return 0, err
	}
	if _, err = socket(3, h, endpoint(local, port), 0); err == nil {
		_, err = socket(11, h, 4, 0)
	}
	if err != nil {
		socket(2, h, 0, 0)
		return 0, err
	}
	return h, nil
}

func (n *Network) Dial(ctx context.Context, to uint64, lane uint8) (net.Conn, error) {
	if to <= n.local || to > 3 || lane < 1 || lane > 2 {
		return nil, syscall.EINVAL
	}
	h, err := socket(1, 1, 0, 0)
	if err != nil {
		return nil, err
	}
	_, err = socket(4, h, endpoint(to, port(n.local, lane)), 0)
	for err == syscall.EINPROGRESS {
		if err = ctx.Err(); err != nil {
			break
		}
		var bits uintptr
		bits, err = socket(7, h, 4, 0)
		if err != nil {
			break
		}
		if bits != 0 {
			var failure uintptr
			failure, err = socket(9, h, 0, 0)
			if err == nil && failure != 0 {
				err = syscall.Errno(failure)
			}
			break
		}
		runtime.Gosched()
		err = syscall.EINPROGRESS
	}
	if err != nil {
		socket(2, h, 0, 0)
		return nil, err
	}
	return connected(h, to)
}

func (n *Network) Accept(ctx context.Context, from uint64, lane uint8) (net.Conn, error) {
	if from == 0 || from >= n.local || lane < 1 || lane > 2 {
		return nil, syscall.EINVAL
	}
	return accept(ctx, n.listeners[from][lane], from)
}
func accept(ctx context.Context, l uintptr, expected uint64) (net.Conn, error) {
	for ctx.Err() == nil {
		h, err := socket(12, l, 0, 0)
		if err == nil {
			return connected(h, expected)
		}
		if err != syscall.EAGAIN {
			return nil, err
		}
		runtime.Gosched()
	}
	return nil, ctx.Err()
}

func connected(handle uintptr, expected uint64) (net.Conn, error) {
	peer, err := socket(8, handle, 1, 0)
	if err == nil && expected != 0 && peer>>16 != uintptr(subnet+expected) {
		err = syscall.EACCES
	}
	var local uintptr
	if err == nil {
		local, err = socket(8, handle, 0, 0)
	}
	if err == nil {
		_, err = socket(16, handle, 1, 1)
	}
	if err == nil && expected != 0 {
		// A lost test machine often sends neither FIN nor RST. Discard
		// a stale transport so that the two surviving members can reconnect.
		_, err = socket(16, handle, 4, uintptr(defaultPeerTimeout/time.Second))
	}
	if err != nil {
		socket(2, handle, 0, 0)
		return nil, err
	}
	return &conn{h: handle, local: tcpAddr(local), peer: tcpAddr(peer)}, nil
}

type conn struct {
	local, peer net.Addr
	mu, rd, wr  sync.Mutex
	h           uintptr
	read, write time.Time
}

func (c *conn) LocalAddr() net.Addr  { return c.local }
func (c *conn) RemoteAddr() net.Addr { return c.peer }

// SetPeerTimeout bounds how long this TCP association tolerates silence.
// Unlike SetDeadline, live traffic and keepalive replies refresh the timer.
func (c *conn) SetPeerTimeout(d time.Duration) error {
	if d < 3*time.Second || d > 600*time.Second || d%time.Second != 0 {
		return syscall.EINVAL
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.h == 0 {
		return net.ErrClosed
	}
	_, err := socket(16, c.h, 4, uintptr(d/time.Second))
	return err
}

// SetNoDelay uses the network service's TCP_NODELAY socket option.
func (c *conn) SetNoDelay(enabled bool) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.h == 0 {
		return net.ErrClosed
	}
	var value uintptr
	if enabled {
		value = 1
	}
	_, err := socket(16, c.h, 1, value)
	return err
}
func (c *conn) Close() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.h == 0 {
		return net.ErrClosed
	}
	_, err := socket(2, c.h, 0, 0)
	c.h = 0
	return err
}
func (c *conn) SetDeadline(t time.Time) error      { return c.deadline(t, true, true) }
func (c *conn) SetReadDeadline(t time.Time) error  { return c.deadline(t, true, false) }
func (c *conn) SetWriteDeadline(t time.Time) error { return c.deadline(t, false, true) }
func (c *conn) deadline(t time.Time, rd, wr bool) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.h == 0 {
		return net.ErrClosed
	}
	if rd {
		c.read = t
	}
	if wr {
		c.write = t
	}
	return nil
}
func (c *conn) transfer(op uintptr, data []byte) (int, error) {
	for {
		c.mu.Lock()
		if c.h == 0 {
			c.mu.Unlock()
			return 0, net.ErrClosed
		}
		d := c.read
		if op == 5 {
			d = c.write
		}
		if !d.IsZero() && !time.Now().Before(d) {
			c.mu.Unlock()
			return 0, os.ErrDeadlineExceeded
		}
		n, err := socket(op, c.h, uintptr(min(len(data), 65536)), uintptr(unsafe.Pointer(&data[0])))
		runtime.KeepAlive(data)
		c.mu.Unlock()
		if err != syscall.EAGAIN {
			if n == 0 && err == nil {
				err = io.EOF
			}
			return int(n), err
		}
		runtime.Gosched()
	}
}
func (c *conn) Read(p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	c.rd.Lock()
	defer c.rd.Unlock()
	return c.transfer(6, p)
}
func (c *conn) Write(p []byte) (int, error) {
	c.wr.Lock()
	defer c.wr.Unlock()
	total := 0
	for total < len(p) {
		n, err := c.transfer(5, p[total:])
		total += n
		if err != nil {
			return total, err
		}
	}
	return total, nil
}

// ListenHTTP accepts external test traffic only on C's provisioned service
// address. These connections never carry cluster control or peer identities.
func (n *Network) ListenHTTP(ctx context.Context) (net.Listener, error) {
	if n.local != 3 {
		return nil, syscall.EACCES
	}
	h, err := listen(n.local, 8080)
	if err != nil {
		return nil, err
	}
	ctx, stop := context.WithCancel(ctx)
	return &listener{ctx: ctx, stop: stop, h: h, addr: tcpAddr(endpoint(n.local, 8080))}, nil
}

type listener struct {
	ctx    context.Context
	stop   context.CancelFunc
	h      uintptr
	addr   net.Addr
	mu     sync.Mutex
	closed bool
}

func (l *listener) Addr() net.Addr { return l.addr }
func (l *listener) Close() error {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.closed {
		return net.ErrClosed
	}
	l.closed = true
	l.stop()
	_, err := socket(2, l.h, 0, 0)
	return err
}
func (l *listener) Accept() (net.Conn, error) {
	for l.ctx.Err() == nil {
		l.mu.Lock()
		if l.closed {
			l.mu.Unlock()
			break
		}
		child, err := socket(12, l.h, 0, 0)
		l.mu.Unlock()
		if err == nil {
			return connected(child, 0)
		}
		if err != syscall.EAGAIN {
			return nil, err
		}
		runtime.Gosched()
	}
	return nil, net.ErrClosed
}
