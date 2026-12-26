// NETLINK_ROUTE requests share the ordinary socket table, poll
// path and datagram buffers. The network service remains the sole owner of
// live interface state. It exports a single snapshot in the shared loan.
package guest

const (
	routeDomain = 16
	newLink     = 16
	loopStatus  = 19
	getLink     = 18
	getAddr     = 22
	getRoute    = 26
	getNeigh    = 30
)

func portUsed(port uint64) bool {
	for i := range &table {
		if table[i].id != 0 && table[i].domain == routeDomain && table[i].port == port {
			return true
		}
	}
	return false
}

func (s *socket) bindPort(port uint64) int64 {
	if s.port != 0 {
		if port == 0 || port == s.port {
			return 0
		}
		return -22
	}
	if port == 0 {
		port = s.suggested
		if port == 0 || portUsed(port) {
			// Only maxSockets-1 other live sockets can occupy this range.
			port = 1<<31 | s.id
			for portUsed(port) {
				port++
			}
		}
	} else if portUsed(port) {
		return -98
	}
	s.port = port
	return 0
}

func (p *page) route(s *socket, op, b, c, d uint64, buf loan) int64 {
	switch op {
	case 2:
		s.id = 0
		return 0
	case 3:
		return s.bindPort(b)
	case 4:
		if b != 0 {
			return -111
		}
		return s.bindPort(0)
	case 5:
		if b > p[3] {
			return -14
		}
		if uint32(c) != 0 || c>>32 > 1 {
			return -111
		}
		if d & ^uint64(64|0x4000) != 0 {
			return -95
		}
		if rc := s.bindPort(0); rc < 0 {
			return rc
		}
		return p.routeQuery(s, buf, b, s.routeAdmin && p[28] == 0 && c>>32 == 1)
	case 6:
		if b > p[3]-8 {
			return -14
		}
		return s.recv(buf, b, c, p[3])
	case 7:
		ready := uint64(4)
		if s.count > 0 {
			ready |= 1
		}
		return int64(b & ready)
	case 8:
		if b == 0 {
			return int64(s.port)
		}
		return 0
	case 9:
		return 0
	}
	return -95
}

func (b loan) le(off, width uint64) uint64 {
	var v uint64
	for i := uint64(0); i < width; i++ {
		v |= uint64(b.get(off+i)) << (8 * i)
	}
	return v
}

type routeRequest struct {
	length, op, flags, seq, sender uint64
	family, index, table, dst      uint64
	dump, hasDst                   bool
}

func (q *routeRequest) parse(buf loan, strict bool) int64 {
	if q.flags&1 == 0 {
		return -22
	}
	q.dump = q.flags&0x300 == 0x300
	var fixed uint64
	switch q.op {
	case getLink:
		fixed = 32
	case getAddr:
		fixed = 24
	case getRoute, getNeigh:
		fixed = 28
	default:
		// Never change the network on receipt of an unprivileged request.
		if q.op >= 16 && (q.op&3 != 2) {
			return -1
		}
		return -95
	}
	if q.length <= 16 {
		return -22
	}
	q.family = uint64(buf.get(16))
	if q.length < fixed {
		// rtgenmsg has one byte of payload. Its three alignment bytes
		// need not be initialized (BusyBox and musl both use this form).
		if q.dump && q.length <= 20 {
			return 0
		}
		return -22
	}
	if q.op == getRoute {
		q.table = uint64(buf.get(20))
	} else {
		q.index = buf.le(20, 4)
	}
	for off := fixed; off < q.length; {
		if q.length-off < 4 {
			return -22
		}
		n, typ := buf.le(off, 2), buf.le(off+2, 2)&0x3fff
		if n < 4 || n > q.length-off {
			return -22
		}
		val := off + 4
		switch {
		case q.op == getLink && typ == 3: // IFLA_IFNAME
			var index uint64
			if (n == 6 || n == 7 && buf.get(val+2) == 0) && buf.le(val, 2) == 0x6f6c {
				index = 1
			}
			if (n == 8 || n == 9 && buf.get(val+4) == 0) && buf.le(val, 4) == 0x30687465 {
				index = 2
			}
			if index == 0 || q.index != 0 && q.index != index {
				return -19
			}
			q.index = index
		case q.op == getLink && typ == 29: // IFLA_EXT_MASK
			if n != 8 {
				return -22
			}
		case q.op == getRoute && typ == 15: // RTA_TABLE
			if n != 8 {
				return -22
			}
			q.table = buf.le(val, 4)
		case q.op == getRoute && typ == 4 || q.op == getNeigh && typ == 8:
			if n != 8 {
				return -22
			}
			q.index = buf.le(val, 4)
		case (q.op == getRoute || q.op == getNeigh) && typ == 1 && q.family == 2:
			if n != 8 {
				return -22
			}
			q.hasDst = true
			for i := uint64(0); i < 4; i++ {
				q.dst = q.dst<<8 | uint64(buf.get(val+i))
			}
		default:
			if strict {
				return -95
			}
		}
		off += (n + 3) &^ 3
	}
	return 0
}

// The cursor writes only the unused portion of the existing circular
// buffer. Commit both datagrams after the entire reply fits. A short read
// discards just one datagram, and MSG_PEEK never advances the cursor.
type routeReply struct {
	s    *socket
	q    *routeRequest
	size uint64
	full bool
}

func (w *routeReply) set(off, width, v uint64) {
	if off+width > ring-w.s.used {
		w.full = true
		return
	}
	for i := uint64(0); i < width; i++ {
		w.s.data[(w.s.head+w.s.used+off+i)%ring] = byte(v)
		v >>= 8
	}
}

func (w *routeReply) reserve(n uint64) uint64 {
	off := w.size
	w.size += (n + 3) &^ 3
	for i := off; i < w.size; i++ {
		w.set(i, 1, 0)
	}
	return off
}

func (w *routeReply) begin(typ, flags, n uint64) uint64 {
	off := w.reserve(16 + n)
	w.set(off+4, 4, typ|flags<<16)
	w.set(off+8, 4, w.q.seq)
	w.set(off+12, 4, w.s.port)
	return off
}

func (w *routeReply) finish(off uint64) { w.set(off, 4, w.size-off) }
func (w *routeReply) attr(typ, n uint64) uint64 {
	off := w.reserve(n + 4)
	w.set(off, 4, n+4|typ<<16)
	return off + 4
}
func (w *routeReply) number(typ, n, v uint64) { w.set(w.attr(typ, n), n, v) }
func (w *routeReply) ip(typ, v uint64) {
	off := w.attr(typ, 4)
	for i := uint64(0); i < 4; i++ {
		w.set(off+3-i, 1, v>>(8*i))
	}
}
func (w *routeReply) label(typ, idx uint64) {
	name := "lo"
	if idx == 2 {
		name = "eth0"
	}
	off := w.attr(typ, uint64(len(name))+1)
	for i := 0; i < len(name); i++ {
		w.set(off+uint64(i), 1, uint64(name[i]))
	}
}

func (w *routeReply) errorReply(rc int64) {
	// NLMSG_ERROR with NLM_F_CAPPED echoes the original message header.
	q := w.q
	off := w.begin(2, 0x100, 20)
	w.set(off+16, 4, uint64(rc))
	w.set(off+20, 4, q.length)
	w.set(off+24, 4, q.op|q.flags<<16)
	w.set(off+28, 4, q.seq)
	w.set(off+32, 4, q.sender)
	w.finish(off)
}

func (w *routeReply) publish(first uint64) int64 {
	s := w.s
	packets := uint64(1)
	if first != 0 && first < w.size {
		packets++
	}
	if w.full || s.count+packets > uint64(len(s.packets)) {
		return -11
	}
	if first == 0 {
		first = w.size
	}
	s.packets[(s.index+s.count)%16].size = first
	if packets == 2 {
		s.packets[(s.index+s.count+1)%16].size = w.size - first
	}
	s.used += w.size
	s.count += packets
	return 0
}

type routeSnapshot [20]uint64

func (w *routeReply) link(v *routeSnapshot, idx, flags uint64) {
	typ, mtu, state, mac, carrier, iface := uint64(772), uint64(65536), uint64(0), uint64(0), uint64(1), v[loopStatus]
	rx, tx, rxbytes, txbytes, rxdrop, txdrop := v[11], v[11], v[16], v[16], v[18], v[18]
	if idx == 2 {
		typ, mtu, state, mac, carrier, iface = 1, v[12], 2, v[1], v[0], 0x1003
		if carrier == 1 {
			state, iface = 6, iface|0x10040
		}
		rx, tx, rxbytes, txbytes, rxdrop, txdrop = v[6], v[7], v[14], v[15], v[10], v[17]
	}
	o := w.begin(16, flags, 16)
	w.set(o+18, 2, typ)
	w.set(o+20, 4, idx)
	w.set(o+24, 4, iface)
	w.label(3, idx)
	w.number(4, 4, mtu)
	w.number(13, 4, 0) // IFLA_TXQLEN: no software transmit queue.
	w.number(16, 1, state)
	w.number(33, 1, carrier)
	w.number(1, 6, mac)
	if idx == 2 {
		w.number(2, 6, 0xffffffffffff)
	} else {
		w.number(2, 6, 0)
	}
	stats := w.attr(23, 25*8) // IFLA_STATS64
	w.set(stats, 8, rx)
	w.set(stats+8, 8, tx)
	w.set(stats+16, 8, rxbytes)
	w.set(stats+24, 8, txbytes)
	w.set(stats+48, 8, rxdrop)
	w.set(stats+56, 8, txdrop)
	w.finish(o)
}

func (w *routeReply) address(v *routeSnapshot, idx, flags uint64) {
	ip, prefix, scope := v[2], v[3], uint64(0)
	if idx == 1 {
		ip, prefix, scope = 0x7f000001, 8, 254
	}
	if ip == 0 {
		return
	}
	o := w.begin(20, flags, 8)
	w.set(o+16, 4, 2|prefix<<8|0x80<<16|scope<<24)
	w.set(o+20, 4, idx)
	w.ip(1, ip)
	w.ip(2, ip)
	if idx == 2 && prefix < 31 {
		w.ip(4, ip|((uint64(1)<<(32-prefix))-1))
	}
	w.label(3, idx)
	cache := w.attr(6, 16)
	w.set(cache, 8, ^uint64(0)) // permanent address, no lease deadline
	w.finish(o)
}

func (w *routeReply) routeMessage(flags, idx, dst, prefix, gateway, source, table, kind uint64) {
	if w.q.index != 0 && w.q.index != idx || w.q.table != 0 && w.q.table != table {
		return
	}
	scope, protocol := uint64(253), uint64(2)
	if gateway != 0 {
		scope, protocol = 0, 3
	}
	if kind == 2 {
		scope = 254
	}
	o := w.begin(24, flags, 12)
	w.set(o+16, 2, 2|prefix<<8)
	w.set(o+20, 4, table|protocol<<8|scope<<16|kind<<24)
	w.number(15, 4, table)
	if prefix != 0 {
		w.ip(1, dst)
	}
	w.number(4, 4, idx)
	if gateway != 0 {
		w.ip(5, gateway)
	}
	if source != 0 {
		w.ip(7, source)
	}
	w.finish(o)
}

func (w *routeReply) routes(v *routeSnapshot, flags uint64) {
	ip, prefix, gateway := v[2], v[3], v[4]
	mask := uint64(0xffffffff) << (32 - prefix)
	if w.q.dump {
		if gateway != 0 {
			w.routeMessage(flags, 2, 0, 0, gateway, 0, 254, 1)
		}
		if ip != 0 {
			w.routeMessage(flags, 2, ip&mask, prefix, 0, ip, 254, 1)
		}
		w.routeMessage(flags, 1, 0x7f000000, 8, 0, 0x7f000001, 255, 2)
		w.routeMessage(flags, 1, 0x7f000001, 32, 0, 0x7f000001, 255, 2)
		if ip != 0 {
			w.routeMessage(flags, 2, ip, 32, 0, ip, 255, 2)
		}
		return
	}
	dst := w.q.dst
	switch {
	case dst>>24 == 127:
		w.routeMessage(0, 1, dst, 32, 0, 0x7f000001, 254, 2)
	case ip != 0 && dst == ip:
		w.routeMessage(0, 1, dst, 32, 0, ip, 254, 2)
	case ip != 0 && dst&mask == ip&mask:
		w.routeMessage(0, 2, dst, 32, 0, ip, 254, 1)
	case gateway != 0:
		w.routeMessage(0, 2, dst, 32, gateway, ip, 254, 1)
	}
}

func (w *routeReply) messages(v *routeSnapshot) {
	q := w.q
	flags := uint64(0)
	if q.dump {
		flags = 2
	}
	if q.op == getLink || q.op == getAddr {
		for i := uint64(1); i <= 2; i++ {
			if q.index != 0 && q.index != i {
				continue
			}
			if q.op == getLink {
				w.link(v, i, flags)
			} else if q.family == 0 || q.family == 2 {
				w.address(v, i, flags)
			}
		}
	} else if q.family == 0 || q.family == 2 {
		if q.op == getRoute {
			w.routes(v, flags)
		} else if v[8] != 0 && (q.index == 0 || q.index == 2) && (!q.hasDst || q.dst == v[8]) {
			o := w.begin(28, flags, 12)
			w.set(o+16, 1, 2)
			w.set(o+20, 4, 2)
			w.set(o+24, 2, 2) // NUD_REACHABLE
			w.set(o+27, 1, 1)
			w.ip(1, v[8])
			w.number(2, 6, v[9])
			w.finish(o)
		}
	}
}

// Accept only the idempotent ifinfomsg used
// by ip link set dev lo up. No attributes, extra messages or other changes
// can share this acknowledgment. Check the same live flags as RTM_GETLINK.
func (p *page) confirmLoopUp(q *routeRequest, buf loan, n uint64, admin bool) int64 {
	if q.flags&1 == 0 {
		return -22
	}
	if !admin {
		return -1
	}
	if q.length < 32 || n != q.length {
		return -22
	}
	if q.length != 32 || q.flags & ^uint64(1|4) != 0 || buf.le(16, 4) != 0 ||
		buf.le(20, 4) != 1 || buf.le(24, 4) != 1 || buf.le(28, 4) != 1 {
		return -95
	}
	flags := p.net(14, loopStatus, 0, 0, 0)
	if flags < 0 {
		return flags
	}
	if flags&0x9 != 0x9 { // IFF_UP | IFF_LOOPBACK
		return -95
	}
	return 0
}

func (p *page) routeQuery(s *socket, buf loan, n uint64, admin bool) int64 {
	if n < 16 {
		return -22
	}
	q := routeRequest{length: buf.le(0, 4), op: buf.le(4, 2), flags: buf.le(6, 2), seq: buf.le(8, 4), sender: buf.le(12, 4)}
	if q.length < 16 || q.length > n {
		return -22
	}
	// Some iproute2 requests send a fixed-size structure with an unused
	// tail. Only queries tolerate padding after nlmsg_len.
	w := routeReply{s: s, q: &q}
	var rc int64
	if q.op == newLink {
		rc = p.confirmLoopUp(&q, buf, n, admin)
		if rc == 0 && q.flags&4 == 0 {
			return int64(n)
		}
	} else {
		rc = q.parse(buf, s.options[10-4] != 0)
	}
	first := uint64(0)
	if rc == 0 {
		if !q.dump && (q.op == getLink || q.op == getAddr) && q.index == 0 {
			rc = -22
		}
	}
	if rc == 0 && q.op != newLink {
		// Capture the query before the gateway can overwrite the shared
		// loan. The callback never sees a guest pointer or a raw netlink
		// message. Keys 1..18 are the same report used by /proc/net.
		if p[3] < 144 {
			return -14
		}
		var v routeSnapshot
		if q.op == getLink {
			carrier := p.net(14, 0, 0, 0, 0)
			if carrier < 0 {
				return carrier
			}
			v[0] = uint64(carrier)
			if q.index == 0 || q.index == 1 {
				flags := p.net(14, loopStatus, 0, 0, 0)
				if flags < 0 {
					return flags
				}
				v[loopStatus] = uint64(flags)
			}
		}
		status := p.net(14, 14, 0, 0, 0)
		if status < 0 {
			return status
		}
		if status != 144 {
			return -5
		}
		for i := uint64(1); i < 19; i++ {
			v[i] = buf.le((i-1)*8, 8)
		}
		if v[3] > 32 {
			return -5
		}
		w.messages(&v)
		first = w.size
		if q.dump {
			done := w.begin(3, 2, 4)
			w.finish(done)
		} else if first == 0 {
			rc = -19
			if q.op == getRoute {
				rc = -101
			}
			if q.op == getNeigh {
				rc = -2
			}
		}
	}
	if rc < 0 || !q.dump && q.flags&4 != 0 {
		w.errorReply(rc)
	}
	if r := w.publish(first); r < 0 {
		return r
	}
	return int64(n)
}
