// Package guest owns socket handles, Unix-domain endpoints and queues. IPv4
// requests delegate to the network service. Only the file service controls
// the final close of a shared open description.
package guest

import "unsafe"

type page [512]uint64
type loan struct{ base unsafe.Pointer }

func addr(v uint64) unsafe.Pointer  { return *(*unsafe.Pointer)(unsafe.Pointer(&v)) }
func (b loan) get(i uint64) byte    { return *(*byte)(unsafe.Add(b.base, i)) }
func (b loan) put(i uint64, v byte) { *(*byte)(unsafe.Add(b.base, i)) = v }
func (b loan) store(i, n uint64) {
	for j := uint64(0); j < 8; j++ {
		b.put(i+j, byte(n>>(8*j)))
	}
}
func (p *page) net(op, a, b, c, d uint64) int64 { return int64(call(p[0], 15, op, a, b, c, d)) }

const (
	maxSockets = 64
	ring       = 16384
	again      = -11
)

type name struct {
	inode uint64
	n     uint64
	data  [108]byte
}

func (n *name) load(buf loan, off, size uint64) {
	n.n = size
	for j := uint64(0); j < size; j++ {
		ch := buf.get(off + j)
		if ch == 0 && j > 0 && n.data[0] != 0 {
			n.n = j
			break
		}
		n.data[j] = ch
	}
}
func (n *name) write(buf loan, off uint64) {
	for j := uint64(0); j < n.n; j++ {
		buf.put(off+j, n.data[j])
	}
}
func (n *name) equal(other *name) bool {
	if n.inode != 0 || other.inode != 0 {
		return n.inode == other.inode
	}
	if n.n != other.n {
		return false
	}
	for i := uint64(0); i < n.n; i++ {
		if n.data[i] != other.data[i] {
			return false
		}
	}
	return true
}

type packet struct {
	sender credential
	from   name
	size   uint64
}
type credential struct{ pid, uid, gid uint64 }
type socket struct {
	listener, peerCred                    credential
	id, domain, kind, net, peer, shutdown uint64
	local, remote                         name
	port, suggested                       uint64 // NETLINK_ROUTE port IDs
	bound, awaitingAccept, routeAdmin     bool
	backlog, first, total                 uint64
	pending                               [8]uint64
	head, used, index, count              uint64
	packets                               [16]packet
	options                               [12]uint64
	data                                  [ring]byte
}

var table [maxSockets]socket
var serial uint64

func find(id uint64) *socket {
	if id == 0 {
		return nil
	}
	s := &table[id%maxSockets]
	if s.id != id {
		return nil
	}
	return s
}
func allocate(domain, kind uint64) *socket {
	for i := 0; i < maxSockets; i++ {
		s := &table[i]
		if s.id != 0 {
			continue
		}
		serial = serial%0x1fffffe + 1
		*s = socket{}
		s.id = serial*maxSockets + uint64(i)
		s.domain = domain
		s.kind = kind
		return s
	}
	return nil
}
func lookup(n *name) *socket {
	for i := 0; i < maxSockets; i++ {
		s := &table[i]
		if s.id != 0 && s.bound && s.local.equal(n) {
			return s
		}
	}
	return nil
}

func (s *socket) connect(n *name, caller credential) int64 {
	if n.n == 0 && s.kind == 2 {
		s.peer = 0
		s.remote.n = 0
		return 0
	}
	dst := lookup(n)
	if dst == nil {
		if n.inode != 0 || n.n != 0 && n.data[0] == 0 {
			return -111
		}
		return -2
	}
	if dst.kind != s.kind {
		return -91
	}
	if s.kind == 2 {
		s.peer = dst.id
		s.remote = dst.local
		return 0
	}
	if s.peer != 0 {
		return -106
	}
	if dst.backlog == 0 {
		return -111
	}
	if dst.total >= dst.backlog {
		return again
	}
	child := allocate(1, 1)
	if child == nil {
		return -23
	}
	child.awaitingAccept = true
	child.peer = s.id
	child.peerCred = caller
	s.peerCred = dst.listener
	child.local = dst.local
	child.remote = s.local
	child.options = dst.options
	s.peer = child.id
	s.remote = dst.local
	dst.pending[(dst.first+dst.total)%8] = child.id
	dst.total++
	return 0
}

func (s *socket) send(buf loan, n, path, flags uint64, sender credential) int64 {
	if flags & ^uint64(0x40|0x4000|0x8000) != 0 {
		return -95
	}
	if s.shutdown&2 != 0 {
		return -32
	}
	dst := find(s.peer)
	if path != 0 {
		if s.kind != 2 {
			return -106
		}
		var target name
		// Bit 63 distinguishes a resolved inode from a loan length.
		if path>>63 != 0 {
			target.inode = path &^ (uint64(1) << 63)
			if target.inode == 0 {
				return -22
			}
		} else {
			target.load(buf, n, path)
		}
		dst = lookup(&target)
		if dst == nil && target.inode != 0 {
			return -111
		}
		if dst == nil {
			return -2
		}
	}
	if dst == nil {
		if s.kind != 2 {
			return -32
		}
		if s.peer != 0 {
			return -111
		}
		return -89
	}
	if dst.kind != s.kind {
		return -91
	}
	if dst.shutdown&1 != 0 {
		return -32
	}
	free := ring - dst.used
	if s.kind != 1 {
		if dst.peer != 0 && dst.peer != s.id {
			return -1
		}
		if n > ring {
			return -90
		}
		if n > free || dst.count == 16 {
			return again
		}
		msg := &dst.packets[(dst.index+dst.count)%16]
		msg.sender = sender
		msg.from = s.local
		msg.size = n
		dst.count++
	} else {
		if n != 0 && free == 0 {
			return again
		}
		if n > free {
			n = free
		}
		if n != 0 && dst.passCred() {
			// Stream credentials change only at sender boundaries. Reuse the
			// packet metadata ring without imposing record semantics on reads.
			tail := &dst.packets[(dst.index+dst.count+15)%16]
			if dst.count == 0 || tail.sender.pid != sender.pid || tail.sender.uid != sender.uid || tail.sender.gid != sender.gid {
				if dst.count == 16 {
					return again
				}
				tail = &dst.packets[(dst.index+dst.count)%16]
				tail.sender, tail.size = sender, 0
				dst.count++
			}
			tail.size += n
		}
	}
	for i := uint64(0); i < n; i++ {
		dst.data[(dst.head+dst.used+i)%ring] = buf.get(i)
	}
	dst.used += n
	return int64(n)
}

func (s *socket) recv(buf loan, n, flags, cap uint64) int64 {
	if flags & ^uint64(2|32|64|256) != 0 {
		return -95
	}
	buf.store(n, 0)
	if s.shutdown&1 != 0 {
		return 0
	}
	count := s.used
	from := &s.remote
	if s.kind != 1 {
		if s.count == 0 {
			// SOCK_SEQPACKET preserves message boundaries while reporting
			// EOF after the peer closes its writing half.
			if s.kind == 5 {
				peer := find(s.peer)
				if peer == nil || peer.shutdown&2 != 0 {
					return 0
				}
			}
			return again
		}
		msg := &s.packets[s.index]
		count = msg.size
		from = &msg.from
	} else if s.used == 0 {
		other := find(s.peer)
		if s.peer == 0 {
			return -107
		}
		if n == 0 || other == nil || other.shutdown&2 != 0 {
			return 0
		}
		return again
	}
	if s.kind == 1 && s.count != 0 {
		count = s.packets[s.index].size
	}
	if cap-n-8 >= from.n {
		buf.store(n, from.n)
		from.write(buf, n+8)
	}
	copied := count
	if copied > n {
		copied = n
	}
	for i := uint64(0); i < copied; i++ {
		buf.put(i, s.data[(s.head+i)%ring])
	}
	if flags&2 == 0 {
		drop := copied
		if s.kind == 1 && s.count != 0 {
			m := &s.packets[s.index]
			m.size -= copied
			if m.size == 0 {
				s.index = (s.index + 1) % 16
				s.count--
			}
		}
		if s.kind != 1 {
			drop = count
			s.index = (s.index + 1) % 16
			s.count--
		}
		s.head = (s.head + drop) % ring
		s.used -= drop
	}
	if s.kind != 1 && flags&32 != 0 {
		return int64(count)
	}
	return int64(copied)
}

func (s *socket) poll(mask uint64) int64 {
	var ready uint64
	if s.backlog != 0 {
		if s.total != 0 {
			ready = 1
		}
	} else {
		dst := find(s.peer)
		if s.count != 0 || s.used > 0 {
			ready |= 1
		}
		if s.shutdown&1 != 0 || s.kind != 2 && (dst == nil || dst.shutdown&2 != 0) {
			ready |= 1 | 0x2000
		}
		if dst == nil {
			ready |= 4
			if s.kind != 2 {
				ready |= 16
			}
		} else if dst.used < ring && dst.count < 16 || dst.shutdown&1 != 0 {
			ready |= 4
		}
	}
	return int64(ready & (mask | 24))
}

func (s *socket) unix(p *page, op, b, c, d uint64, buf loan, cap uint64, caller credential) int64 {
	switch op {
	case 2:
		for s.total != 0 {
			pending := find(s.pending[s.first])
			if pending != nil {
				pending.id = 0
			}
			s.first = (s.first + 1) % 8
			s.total--
		}
		s.id = 0
		return 0
	case 3, 4:
		if b > 108 {
			return -22
		}
		var path name
		path.load(buf, 0, b)
		path.inode = c
		if op == 4 {
			if s.passCred() && !s.bound {
				s.autobind()
			}
			return s.connect(&path, caller)
		}
		if s.bound || path.n == 0 {
			return -22
		}
		if lookup(&path) != nil {
			return -98
		}
		s.local = path
		s.bound = true
		return 0
	case 5:
		if b > cap || c>>63 == 0 && (c > 108 || c > cap-b) {
			return -14
		}
		if s.kind == 2 && s.passCred() && !s.bound {
			s.autobind()
		}
		return s.send(buf, b, c, d, credential{p[18], p[26], p[27]})
	case 6:
		if b > cap-8 {
			return -14
		}
		// Operation 6 returns the sender in existing metadata slots.
		p[16], p[17] = 0, 0
		if s.passCred() && s.count != 0 && s.shutdown&1 == 0 {
			sender := s.packets[s.index].sender
			p[16], p[17] = sender.pid, sender.uid|sender.gid<<32
		}
		return s.recv(buf, b, c, cap)
	case 7:
		return s.poll(b)
	case 8:
		path := &s.local
		if b != 0 {
			if s.peer == 0 {
				return -107
			}
			path = &s.remote
		}
		path.write(buf, 0)
		return int64(path.n)
	case 9:
		return 0
	case 10:
		if b > 2 {
			return -22
		}
		s.shutdown |= b + 1
		return 0
	case 11:
		if s.kind != 1 || !s.bound || s.peer != 0 {
			return -22
		}
		if b == 0 {
			b = 1
		}
		if b > 8 {
			b = 8
		}
		s.backlog = b
		s.listener = caller
		return 0
	case 12:
		if s.backlog == 0 {
			return -22
		}
		if s.total == 0 {
			return again
		}
		id := s.pending[s.first]
		s.first = (s.first + 1) % 8
		s.total--
		if accepted := find(id); accepted != nil {
			accepted.awaitingAccept = false
		}
		return int64(id)
	case 23:
		cred := s.peerCred
		if cred.pid == 0 {
			cred.uid, cred.gid = 0xffffffff, 0xffffffff
		}
		buf.store(0, cred.pid|cred.uid<<32)
		buf.store(8, cred.gid)
		return 0
	case 22:
		// Only UnixFiles can see this handle. A pending connection has
		// no file description yet to own and eventually release rights.
		if s.kind != 1 {
			return -95
		}
		peer := find(s.peer)
		if peer == nil || peer.peer != s.id {
			return -32
		}
		if peer.awaitingAccept {
			return -95
		}
		return int64(peer.id | peer.used<<32)
	case 18:
		if s.kind != 1 && s.count != 0 {
			return int64(s.packets[s.index].size)
		}
		return int64(s.used)
	}
	return -95
}

// Entry receives the serial control page from the resident gateway. Public
// operation numbers match h15 except open(domain,type), socketpair(type)
// and info(handle). Unix names are length-delimited, with a leading zero
// retained for abstract addresses. No user pointers enter this service.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 {
		return ^uint64(13)
	}
	p := (*page)(addr(arg))
	if p[2] == 0 || p[3] < 128 || p[2] > ^uint64(0)-p[3] {
		return ^uint64(13)
	}
	if op == 191 && p[500] == 0x31414e47 {
		return uint64(p.control(loan{addr(p[2])}))
	}
	return uint64(p.dispatch(op, loan{addr(p[2])}))
}

// UDP uses the otherwise idle pending ring for local send failures, not
// incoming data. Each entry holds a packed IPv4 endpoint and a 16-bit errno.
// No ICMP errors are inferred from timeouts or from unrelated traffic.
const receiveErrors = 11

func (s *socket) recordError(dest uint64, rc int64) {
	if s.options[receiveErrors-4] == 0 || s.total == uint64(len(s.pending)) {
		return
	}
	if dest == 0 {
		dest = s.peer
	}
	if dest == 0 || dest>>48 != 0 || (rc != -90 && rc != -101) {
		return
	}
	s.pending[(s.first+s.total)%uint64(len(s.pending))] = uint64(-rc)<<48 | dest
	s.total++
}

func (p *page) dispatch(op uint64, buf loan) int64 {
	a, b, c, d := p[4], p[5], p[6], p[7]
	switch op {
	case 21:
		// File service performs pathname permission checks. Unlink drops
		// the binding without discarding connected peers or queued data.
		if a == 0 || a > 108 || b > 1 || buf.get(0) != '/' {
			return -22
		}
		var path name
		path.load(buf, 0, a)
		if path.n != a {
			return -22
		}
		s := lookup(&path)
		if s == nil {
			return -2
		}
		if b == 1 {
			s.bound = false
		}
		return int64(s.id)
	case 1, 19:
		if a != 1 && a != 2 && a != routeDomain || op == 19 && a != 1 {
			return -97
		}
		if a == routeDomain && b != 2 && b != 3 ||
			a != routeDomain && b != 1 && b != 2 && !(b == 5 && op == 19 && a == 1) {
			return -94
		}
		s := allocate(a, b)
		if s == nil {
			return -23
		}
		if op == 19 {
			peer := allocate(a, b)
			if peer == nil {
				s.id = 0
				return -23
			}
			s.peer = peer.id
			peer.peer = s.id
			s.peerCred = credential{c, p[28], p[29]}
			peer.peerCred = s.peerCred
			return int64(s.id | peer.id<<32)
		}
		if a == routeDomain {
			s.suggested = uint64(uint32(c))
			s.routeAdmin = p[28] == 0 && c>>32 == 1
		}
		if a == 2 {
			r := p.net(1, b, 0, 0, 0)
			if r < 0 {
				s.id = 0
				return r
			}
			s.net = uint64(r)
		}
		return int64(s.id)
	case 13, 14, 15:
		return p.net(op, a, b, c, d)
	}
	s := find(a)
	if s == nil {
		return -9
	}
	if op == 20 {
		return int64(s.domain | s.kind<<8)
	}
	udp := s.domain == 2 && s.kind == 2
	if (op == 16 || op == 17) && b >= 4 && b < 16 {
		if b == passCredentials {
			if s.domain != 1 {
				return -92
			}
			if op == 16 {
				s.setPassCred(c != 0)
				return 0
			}
		}
		if b == receiveErrors {
			if !udp {
				return -92
			}
			if op == 16 && c == 0 {
				s.first, s.total = 0, 0
			} else if c != 0 {
				c = 1
			}
		}
		if op == 16 {
			s.options[b-4] = c
			return 0
		}
		return int64(s.options[b-4])
	}
	if s.domain == 1 {
		pid := d
		if op == 11 {
			pid = c
		}
		return s.unix(p, op, b, c, d, buf, p[3], credential{pid, p[28], p[29]})
	}
	if s.domain == routeDomain {
		return p.route(s, op, b, c, d, buf)
	}
	if op < 2 || op > 18 {
		return -38
	}
	if udp && op == 6 && c&0x2000 != 0 { // MSG_ERRQUEUE is always nonblocking.
		if c & ^uint64(0x2000|64|32|2) != 0 {
			return -95
		}
		if b > p[3]-16 {
			return -14
		}
		if s.total == 0 {
			return again
		}
		item := s.pending[s.first]
		buf.store(b, item&((1<<48)-1))
		buf.store(b+8, item>>48)
		s.first = (s.first + 1) % uint64(len(s.pending))
		s.total--
		return 0
	}
	r := p.net(op, s.net, b, c, d)
	if udp {
		switch op {
		case 4:
			if r == 0 {
				s.peer = b
			}
		case 5:
			s.recordError(c, r)
		case 7:
			if r >= 0 && s.total != 0 {
				r |= 8 // POLLERR, even if not requested
			}
		}
	}
	if op == 2 {
		s.id = 0
	}
	if op == 12 && r > 0 {
		child := allocate(2, 1)
		if child == nil {
			p.net(2, uint64(r), 0, 0, 0)
			return -23
		}
		child.net = uint64(r)
		child.options = s.options
		return int64(child.id)
	}
	return r
}
