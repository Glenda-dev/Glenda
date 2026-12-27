//go:build glendaguest

// Package guest owns the network service's device and socket dispatch.
// Ethernet traffic crosses the driver gateway only in the shared loan.
// The embedded stack owns the separate persistent buffer grant.
//
// Endpoints pack an IPv4 integer above a 16-bit port. Operation 13 pumps
// traffic and timers. Operation 14 selects diagnostics by its first argument.
// Key 0 queries driver link state. Keys 1 through 5 read the MAC, IPv4,
// prefix length, default gateway and DNS address. Keys 6 through 13 give
// RX frames, TX frames, last ARP neighbor IPv4 and MAC, dropped and local
// frames, MTU and outbound ARP requests, respectively. MACs are little endian.
// Key 14 returns 18 little-endian u64s. Keys 1..13 are followed by wire
// RX bytes, acknowledged TX bytes, local bytes, TX drops and local drops.
// Key 19 returns loopback interface flags from the active IP stack.
// Operation 15 sets address, prefix, gateway and DNS. A zero gateway removes
// the default route. Address changes with active sockets return -EBUSY.
//
// All socket operations are nonblocking. Connect returns -EINPROGRESS and
// uses a 30 second timeout. Poll readiness and read SO_ERROR for completion.
// An empty queue or full send buffer returns -EAGAIN. Unsupported options
// return -ENOPROTOOPT. Options 1, 2 and 3 control NODELAY, keepalive and TTL.
// The persona owns blocking retries, signal handling and user copies.
package guest

import "unsafe"

//go:linkname gate glenda_gate
func gate(gateway, handle, op, a, b, c, d uint64) uint64

//go:linkname ip glenda_ip
func ip(op, a, b, c, d, loan, capacity uint64) uint64

type page [512]uint64

const (
	driver  = 19
	frame   = 1536
	invalid = ^uint64(21)
	again   = ^uint64(10)
)

var started bool
var saved [frame]byte

func (p *page) call(op, a, b, c, d uint64) uint64 {
	return ip(op, a, b, c, d, p[2], p[3])
}

func (p *page) start(buf *[frame]byte) uint64 {
	mac := gate(p[0], driver, 1, 0, 0, 0, 0)
	if int64(mac) < 0 {
		return mac
	}
	n := gate(p[0], 0, 10, 0, 8, 0, 0)
	if n != 8 {
		return ^uint64(4)
	}
	var seed uint64
	for i := uint64(0); i < 8; i++ {
		seed |= uint64(buf[i]) << (8 * i)
	}
	r := p.call(100, mac, seed, p[26], p[27])
	if r == 0 {
		started = true
	}
	return r
}

// Bound work per call even if the wire is continuously busy. Keep a
// backpressured TX frame at the head until the driver accepts it.
func (p *page) pump(receive bool) uint64 {
	if receive {
		for i := 0; i < 32; i++ {
			n := gate(p[0], driver, 2, frame, 0, 0, 0)
			if n == again || n == 0 {
				break
			}
			if int64(n) < 0 {
				return n
			}
			if r := p.call(101, n, 0, 0, 0); int64(r) < 0 {
				return r
			}
		}
	}
	now := gate(p[0], 0, 7, 0, 0, 0, 0)
	if int64(now) < 0 {
		return now
	}
	if r := p.call(102, now, 0, 0, 0); int64(r) < 0 {
		return r
	}
	for i := 0; i < 64; i++ {
		n := p.call(103, 0, 0, 0, 0)
		if n == 0 {
			break
		}
		if int64(n) < 0 {
			return n
		}
		r := gate(p[0], driver, 3, n, 0, 0, 0)
		if r == again {
			break
		}
		if int64(r) < 0 {
			return r
		}
		if r != n {
			return ^uint64(4)
		}
		p.call(104, 0, 0, 0, 0)
	}
	return 0
}

// Entry handles socket calls and private controller operations. The gateway
// serializes access, including nested calls to the independent driver.
// Preserve the first frame-sized portion of the loan across device calls.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if op == 0 || (op > 18 && (op < 64 || op > 71)) || arg == 0 || arg&7 != 0 {
		return invalid
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	if p[0] == 0 || p[2] == 0 || p[3] < frame || p[2] > ^uint64(0)-p[3] {
		return invalid
	}
	a, b, c, d := p[4], p[5], p[6], p[7]
	addr := p[2]
	buf := (*[frame]byte)(*(*unsafe.Pointer)(unsafe.Pointer(&addr)))
	if op >= 64 {
		return proxy.control(op, a, b, buf)
	}
	if started && proxy.handles(op, a, b) {
		return proxy.socket(p, op, a, b, c, d, buf)
	}
	saved = *buf
	if !started {
		if r := p.start(buf); r != 0 {
			*buf = saved
			return r
		}
	}
	pre := p.pump(true)
	*buf = saved
	if int64(pre) < 0 && op != 2 {
		return pre
	}
	if op == 14 && a == 0 {
		return gate(p[0], driver, 5, 0, 0, 0, 0)
	}
	r := p.call(op, a, b, c, d)
	if op == 13 || op == 14 {
		return r
	}
	saved = *buf
	// A successful stream write is already queued. A later transport
	// error must not cause the persona to resend accepted bytes.
	p.pump(false)
	*buf = saved
	return r
}
