//go:build glendaguest

package guest

// Linux sockaddr, msghdr and option structures stay in the persona. The
// socket service sees file-independent handles and length-delimited loans.
func (p *page) sock(op, a, b, c, d uint64) int64 { return p.call(13, op, a, b, c, d) }

func (p *page) installSocket(id, flags uint64) int64 {
	fd := p.files(30, id, flags, 0, 0)
	if fd < 0 {
		p.sock(2, id, 0, 0, 0)
	}
	return fd
}

// AF_NETLINK port IDs are u32. Bit 32 in the internal port argument carries
// the checked CAP_NET_ADMIN of the opener or the current sender. Never take
// that bit from a sockaddr, message flags, or the netlink payload.
func (t *task) socketPort(domain, port uint64) uint64 {
	if domain != 16 {
		return port
	}
	port = uint64(uint32(port))
	if t.euid == 0 && t.capBound&(1<<12) != 0 {
		port |= 1 << 32
	}
	return port
}

func (p *page) newSocket(domain, kind, protocol, pair, pid uint64, isPair bool) int64 {
	if domain != 1 && domain != 2 && !(domain == 16 && !isPair) {
		return -97
	}
	if kind & ^uint64(0x8080f) != 0 {
		return -22
	}
	typ := kind & 15
	if domain == 16 {
		// AF_NETLINK accepts SOCK_DGRAM and SOCK_RAW. Only protocol 0
		// (NETLINK_ROUTE) has a backing service.
		if typ != 2 && typ != 3 {
			return -94
		}
	} else if typ != 1 && typ != 2 && !(typ == 5 && domain == 1 && isPair) {
		return -94
	}
	if protocol != 0 && (domain != 2 || typ == 1 && protocol != 6 || typ == 2 && protocol != 17) {
		return -93
	}
	op := uint64(1)
	if isPair {
		op = 19
	}
	r := p.sock(op, domain, typ, pid, 0)
	if r < 0 {
		return r
	}
	fd := p.installSocket(uint64(uint32(r)), kind)
	if !isPair {
		return fd
	}
	other := uint64(r) >> 32
	if fd < 0 {
		p.sock(2, other, 0, 0, 0)
		return fd
	}
	fd2 := p.installSocket(other, kind)
	if fd2 >= 0 {
		p.set(0, uint64(fd)|uint64(fd2)<<32)
		if p.copyout(pair, 0, 8) >= 0 {
			return 0
		}
		p.files(2, uint64(fd2), 0, 0, 0)
		fd2 = -14
	}
	p.files(2, uint64(fd), 0, 0, 0)
	return fd2
}

func (p *page) be(i, n uint64) uint64 {
	v := uint64(0)
	for j := uint64(0); j < n; j++ {
		v = v<<8 | uint64(p.get(i+j))
	}
	return v
}
func (p *page) putBE(i, n, v uint64) {
	for j := uint64(0); j < n; j++ {
		p.put(i+n-j-1, byte(v>>(8*j)))
	}
}

// IPv4 endpoints are packed as address<<16|port, both numeric. Unix names
// immediately follow any payload. Abstract Unix names retain embedded NULs.
func (p *page) inAddress(domain, addr, size, offset uint64) int64 {
	if size < 2 || size > 128 {
		return -22
	}
	scratch := p[3] - 256
	if p.copyin(addr, scratch, size) < 0 {
		return -14
	}
	family := p.word(scratch) & 65535
	if family == 0 {
		return 0
	}
	if family != domain {
		return -97
	}
	if domain == 2 {
		if size < 16 {
			return -22
		}
		return int64(p.be(scratch+4, 4)<<16 | p.be(scratch+2, 2))
	}
	if domain == 16 {
		if size < 12 {
			return -22
		}
		if uint32(p.word(scratch+8)) != 0 {
			return -1 // no multicast subscriptions or transmission
		}
		return int64(uint32(p.word(scratch + 4)))
	}
	if size > 110 || offset > scratch-108 {
		return -22
	}
	for i := uint64(0); i < size-2; i++ {
		p.put(offset+i, p.get(scratch+2+i))
	}
	return int64(size - 2)
}

// addrlen is either the caller's socklen_t pointer or msg_namelen. Report
// the full address length even when the destination is shorter.
func (p *page) outAddress(domain, value, off, addr, addrlen uint64) int64 {
	if addr == 0 {
		return 0
	}
	tmp := p[3] - 256
	if addrlen == 0 || p.copyin(addrlen, tmp+128, 4) < 0 {
		return -14
	}
	limit := uint64(uint32(p.word(tmp + 128)))
	p.set(tmp, domain)
	p.set(tmp+8, 0)
	size := uint64(16)
	if domain == 2 {
		p.putBE(tmp+2, 2, value)
		p.putBE(tmp+4, 4, value>>16)
	} else if domain == 16 {
		p.set(tmp, domain|value<<32)
		size = 12 // sockaddr_nl with zero padding and groups
	} else {
		if value > 108 {
			return -22
		}
		for i := uint64(0); i < value; i++ {
			p.put(tmp+2+i, p.get(off+i))
		}
		size = value + 2
		if value != 0 && p.get(tmp+2) != 0 && value < 108 {
			p.put(tmp+size, 0)
			size++
		}
	}
	p.set(tmp+128, size)
	if limit > size {
		limit = size
	}
	if limit != 0 && p.copyout(addr, tmp, limit) < 0 {
		return -14
	}
	return p.copyout(addrlen, tmp+128, 4)
}

func (p *page) sockName(id, domain, peer, addr, length uint64) int64 {
	v := p.sock(8, id, peer, 0, 0)
	if v < 0 {
		return v
	}
	return p.outAddress(domain, uint64(v), 0, addr, length)
}
func (p *page) socketWait(t *task, fd, id, flags, key uint64) int64 {
	if flags&64 != 0 || p.files(11, fd, 3, 0, 0)&0x800 != 0 {
		return -11
	}
	if t.deadline == 0 {
		ns := p.sock(17, id, key, 0, 0)
		if ns > 0 {
			t.deadline = p.now() + uint64(ns)
		}
	}
	if t.deadline == 0 || p.now() < t.deadline {
		t.blocked = true
	}
	return -11
}

// VFS walks use the shared loan, so save the original sockaddr for
// getsockname. Abstract names never enter the pathname namespace.
func (p *page) unixAddress(fd, n, create uint64) (uint64, int64) {
	if n == 0 || p.get(0) == 0 {
		return n, 0
	}
	var spelling [108]byte
	length := uint64(0)
	for length < n && p.get(length) != 0 {
		spelling[length] = p.get(length)
		length++
	}
	node := p.files(61, fd, length, create, 0)
	if node < 0 {
		return 0, node
	}
	if node == 0 {
		const logName = "/dev/log"
		for i := 0; i < len(logName); i++ {
			p.put(uint64(i), logName[i])
		}
		return uint64(len(logName)), 0
	}
	for i := uint64(0); i < length; i++ {
		p.put(i, spelling[i])
	}
	return length, node
}

func (p *page) socket(t *task, n, a, b, c, d, e, f uint64) int64 {
	if n == 198 || n == 199 {
		return p.newSocket(a, b, c, d, t.socketPort(a, p.getpid(t)), n == 199)
	}
	r := p.files(31, a, 0, 0, 0)
	if r < 0 {
		return r
	}
	id := uint64(r)
	info := p.sock(20, id, 0, 0, 0)
	if info < 0 {
		return info
	}
	domain, kind := uint64(info)&255, uint64(info)>>8
	switch n {
	case 200, 203:
		if n == 203 && t.waitnr == 203 && domain == 2 && kind == 1 {
			ready := p.sock(7, id, 4, 0, 0)
			if ready < 0 {
				return ready
			}
			if ready == 0 {
				return p.socketWait(t, a, id, 0, 5)
			}
			return -p.sock(9, id, 0, 0, 0)
		}
		if n == 200 && domain == 1 && p.sock(8, id, 0, 0, 0) > 0 {
			return -22
		}
		value := p.inAddress(domain, b, c, 0)
		if value < 0 {
			return value
		}
		length := uint64(value)
		var node int64
		var pid uint64
		if domain == 1 {
			create := uint64(0)
			if n == 200 {
				create = 1
			}
			length, node = p.unixAddress(a, length, create)
			if node < 0 {
				return node
			}
			pid = p.getpid(t)
		}
		if n == 200 {
			return p.sock(3, id, length, uint64(node), 0)
		}
		r = p.sock(4, id, length, uint64(node), pid)
		if r == -115 && p.files(11, a, 3, 0, 0)&0x800 == 0 {
			return p.socketWait(t, a, id, 0, 5)
		}
		if r == -11 {
			return p.socketWait(t, a, id, 0, 5)
		}
		return r
	case 201:
		if domain == 1 {
			return p.sock(11, id, b, p.getpid(t), 0)
		}
		return p.sock(11, id, b, 0, 0)
	case 202, 242:
		if n == 202 {
			d = 0
		}
		if d & ^uint64(0x80800) != 0 {
			return -22
		}
		child := p.sock(12, id, 0, 0, 0)
		if child == -11 {
			return p.socketWait(t, a, id, 0, 4)
		}
		if child < 0 {
			return child
		}
		if b != 0 {
			if rc := p.sockName(uint64(child), domain, 1, b, c); rc < 0 {
				p.sock(2, uint64(child), 0, 0, 0)
				return rc
			}
		}
		return p.installSocket(uint64(child), d)
	case 204, 205:
		return p.sockName(id, domain, n-204, b, c)
	case 206, 207:
		return p.transfer(t, a, id, domain, kind, b, c, d, e, f, 0, n == 206, false, socketControl{})
	case 208, 209:
		return p.sockOption(id, domain, kind, b, c, d, e, n == 208)
	case 210:
		if domain == 1 && kind == 1 {
			return p.files(28, a, b, 0, 0)
		}
		return p.sock(10, id, b, 0, 0)
	case 211, 212:
		return p.message(t, a, id, domain, kind, b, c, n == 211)
	case 243, 269:
		if c == 0 || c > 1024 {
			return -22
		}
		if n == 243 {
			if rc := p.timeout(t, e); rc < 0 {
				return rc
			}
		}
		for i := uint64(0); i < c; i++ {
			msg := b + 64*i
			flags := d &^ uint64(0x10000)
			if i != 0 {
				flags |= 64
			}
			count := p.message(t, a, id, domain, kind, msg, flags, n == 269)
			if count < 0 {
				if i != 0 {
					return int64(i)
				}
				if n == 243 && count == -11 && e != 0 && !t.blocked && p.now() >= t.deadline {
					return 0
				}
				return count
			}
			p.set(0, uint64(count))
			if p.copyout(msg+56, 0, 4) < 0 {
				return -14
			}
		}
		return int64(c)
	}
	return -38
}

// Linux 64-bit msghdr uses a 16-byte cmsghdr aligned to 8 bytes.
// This profile transfers one descriptor per Unix stream control message.
type socketControl struct{ addr, size, fd, pid, ids uint64 }

func (p *page) message(t *task, fd, id, domain, kind, msg, flags uint64, send bool) int64 {
	if p.copyin(msg, 0, 56) < 0 {
		return -14
	}
	name, nlen, vec, nvec := p.word(0), uint64(uint32(p.word(8))), p.word(16), p.word(24)
	control := socketControl{addr: p.word(32), size: p.word(40)}
	if send && control.size != 0 {
		if domain != 1 {
			return -95
		}
		if control.size >= 28 && control.size <= 32 {
			if p.copyin(control.addr, 0, 28) < 0 {
				return -14
			}
			if p.word(8) != 1|2<<32 {
				return -95
			}
			if p.word(0) != 28 {
				return -22
			}
			if p.word(16) != p.getpid(t)|t.uid<<32 || uint64(uint32(p.word(24))) != t.gid {
				return -1
			}
			// Never forward untrusted control bytes as credentials.
			control.size = 0
		} else {
			if kind != 1 || name != 0 && nlen != 0 {
				return -95
			}
			if control.size < 20 {
				return -22
			}
			if control.size > 24 {
				return -95
			}
			if p.copyin(control.addr, 0, 20) < 0 {
				return -14
			}
			if p.word(0) != 20 {
				return -22
			}
			if p.word(8) != 1|1<<32 {
				return -95
			}
			control.fd = uint64(uint32(p.word(16)))
		}
	}
	if nvec > 1024 {
		return -90
	}
	if !send {
		nlen = msg + 8
	}
	return p.transfer(t, fd, id, domain, kind, vec, nvec, flags, name, nlen, msg, send, true, control)
}

// Gather a complete datagram before one send. On receive, reserve space
// above the payload for the peer and for the caller's checked iovec array.
func (p *page) transfer(t *task, fd, id, domain, kind, ptr, count, flags, name, nlen, msg uint64, send, vector bool, control socketControl) int64 {
	scratch := p[3] - 256 - count*16
	size := count
	if vector {
		if count > 0 && p.copyin(ptr, scratch, count*16) < 0 {
			return -14
		}
		size = 0
		for i := uint64(0); i < count; i++ {
			part := p.word(scratch + 16*i + 8)
			if part > 0x7fffffff-size {
				return -22
			}
			size += part
		}
	} else {
		scratch = p[3] - 256
	}
	if size > scratch-128 {
		if kind != 1 && send {
			return -90
		}
		size = scratch - 128
	}
	if send {
		var destination uint64
		if name != 0 && nlen != 0 {
			dest := p.inAddress(domain, name, nlen, 0)
			if dest < 0 {
				return dest
			}
			destination = uint64(dest)
			if domain == 1 {
				length, node := p.unixAddress(fd, destination, 0)
				if node < 0 {
					return node
				}
				if node != 0 {
					destination = 1<<63 | uint64(node)
				} else {
					destination = length
					for i := length; i > 0; i-- {
						p.put(size+i-1, p.get(i-1))
					}
				}
			}
		}
		if vector {
			if p.sockVector(scratch, count, size, true) < 0 {
				return -14
			}
		} else if size != 0 && p.copyin(ptr, 0, size) < 0 {
			return -14
		}
		var r int64
		if control.size != 0 {
			if size == 0 {
				return -22
			}
			r = p.files(44, fd, size, flags, control.fd)
		} else if domain == 1 && kind == 1 && destination == 0 {
			r = p.files(58, fd, size, flags, 0)
		} else {
			if domain == 1 {
				p[18] = p.getpid(t)
			}
			r = p.sock(5, id, size, t.socketPort(domain, destination), flags)
		}
		if r == -32 && flags&0x4000 == 0 {
			p.proc(11, p[22], 13, 0, 0)
		}
		if r == -11 {
			return p.socketWait(t, fd, id, flags, 5)
		}
		return r
	}
	receiveFlags := flags &^ uint64(0x40000000)
	if vector && kind != 1 {
		receiveFlags |= 32
	}
	var r int64
	var right uint64
	if domain == 1 && kind == 1 {
		options := uint64(0)
		if vector && control.addr != 0 && control.size >= 20 {
			if control.size >= 52 || p.sock(17, id, 12, 0, 0) == 0 {
				options = 1
			}
		}
		if flags&0x40000000 != 0 {
			options |= 2
		}
		r = p.files(45, fd, size, receiveFlags, options)
		if r >= 0 {
			right = uint64(r) >> 32
			r = int64(uint32(r))
		}
	} else {
		r = p.sock(6, id, size, receiveFlags, 0)
	}
	if r == -11 {
		if flags&0x2000 != 0 {
			return -11
		}
		return p.socketWait(t, fd, id, flags, 4)
	}
	if r < 0 {
		return r
	}
	if domain == 1 && vector {
		control.pid, control.ids = p[16], p[17]
	}
	rc := p.finishMessage(domain, ptr, count, flags, name, nlen, msg, vector, control, right, size, scratch, r)
	if rc < 0 && right != 0 && right != 129 {
		// No installed fd may survive a failed user copyout.
		p.files(2, right-1, 0, 0, 0)
	}
	return rc
}

func (p *page) finishMessage(domain, ptr, count, flags, name, nlen, msg uint64, vector bool, control socketControl, right, size, scratch uint64, r int64) int64 {
	copied := uint64(r)
	var resultFlags uint64
	if copied > size {
		copied = size
		resultFlags = 32
		if flags&32 == 0 {
			r = int64(size)
		}
	}
	if vector {
		if p.sockVector(scratch, count, copied, false) < 0 {
			return -14
		}
	} else if copied != 0 && p.copyout(ptr, 0, copied) < 0 {
		return -14
	}
	if name != 0 {
		if rc := p.outAddress(domain, p.word(size), size+8, name, nlen); rc < 0 {
			return rc
		}
	}
	if vector {
		var length uint64
		if domain == 2 && flags&0x2000 != 0 {
			resultFlags |= 0x2000 // MSG_ERRQUEUE
			length = control.size
			if control.addr == 0 || length < 16 {
				length = 0
			}
			if length < 48 {
				resultFlags |= 8 // MSG_CTRUNC
			} else {
				length = 48
			}
			if length != 0 {
				// cmsghdr + sock_extended_err + AF_UNSPEC offender.
				errno := p.word(size + 8)
				p.set(0, length)
				p.set(8, 11<<32)       // SOL_IP, IP_RECVERR
				p.set(16, errno|1<<32) // SO_EE_ORIGIN_LOCAL
				p.set(24, 0)
				p.set(32, 0)
				p.set(40, 0)
				if p.copyout(control.addr, 0, length) < 0 {
					return -14
				}
			}
		} else if control.pid != 0 {
			length = p.credentialControl(control, right, &resultFlags)
			if length != 0 && p.copyout(control.addr, 0, length) < 0 {
				return -14
			}
		} else if right == 129 {
			resultFlags |= 8 // MSG_CTRUNC
		} else if right != 0 {
			length = control.size
			if length > 24 {
				length = 24
			}
			p.set(0, 20)
			p.set(8, 1|1<<32)
			p.set(16, right-1)
			if p.copyout(control.addr, 0, length) < 0 {
				return -14
			}
		}
		p.set(0, length)
		p.set(8, resultFlags|flags&0x40000000)
		if p.copyout(msg+40, 0, 12) < 0 {
			return -14
		}
	}
	return r
}

func (p *page) sockVector(scratch, count, total uint64, in bool) int64 {
	off := uint64(0)
	for i := uint64(0); i < count && off < total; i++ {
		base, size := p.word(scratch+16*i), p.word(scratch+16*i+8)
		if size > total-off {
			size = total - off
		}
		if size == 0 {
			continue
		}
		if in && p.copyin(base, off, size) < 0 || !in && p.copyout(base, off, size) < 0 {
			return -14
		}
		off += size
	}
	return 0
}

func (p *page) sockOption(id, domain, kind, level, opt, val, length uint64, set bool) int64 {
	if domain == 1 && level == 1 && opt == 17 && !set {
		if p.copyin(length, 0, 4) < 0 {
			return -14
		}
		size := uint64(uint32(p.word(0)))
		if size > 12 {
			size = 12
		}
		if rc := p.sock(23, id, 0, 0, 0); rc < 0 {
			return rc
		}
		if size > 0 && p.copyout(val, 0, size) < 0 {
			return -14
		}
		p.set(0, size)
		return p.copyout(length, 0, 4)
	}
	var key uint64
	fixed := int64(-1)
	if level == 1 {
		switch opt {
		case 2:
			key = 6
		case 3:
			fixed = int64(kind)
		case 4:
			if set {
				return -92
			}
			fixed = p.sock(9, id, 0, 0, 0)
		case 7:
			key = 7
		case 8:
			key = 8
		case 9:
			key = 2
		case 15:
			key = 9
		case 16:
			if domain != 1 {
				return -92
			}
			key = 12 // SO_PASSCRED
		case 20:
			key = 4
		case 21:
			key = 5
		case 38:
			fixed = 0
			if domain == 2 {
				if kind == 1 {
					fixed = 6
				} else {
					fixed = 17
				}
			}
		case 39:
			fixed = int64(domain)
		default:
			return -92
		}
	} else if domain == 16 && level == 270 && opt == 12 {
		key = 10 // NETLINK_GET_STRICT_CHK
	} else if domain == 2 && level == 6 && opt == 1 {
		key = 1
	} else if domain == 2 && kind == 2 && level == 0 && opt == 11 {
		key = 11 // IP_RECVERR on IPv4 datagram sockets
	} else if domain == 2 && level == 0 && opt == 2 {
		key = 3
	} else {
		return -92
	}
	size := uint64(4)
	if key == 4 || key == 5 {
		size = 16
	}
	if set {
		if fixed >= 0 {
			return -92
		}
		if key == 11 && length > 0 && length < 4 {
			if p.copyin(val, 0, 1) < 0 {
				return -14
			}
			return p.sock(16, id, key, uint64(p.get(0)), 0)
		}
		if length < size {
			return -22
		}
		if size == 16 {
			ns := p.duration(val, 1000000)
			if ns < 0 {
				return ns
			}
			return p.sock(16, id, key, uint64(ns), 0)
		}
		if p.copyin(val, 0, 4) < 0 {
			return -14
		}
		v := uint64(uint32(p.word(0)))
		if key == 6 || key == 9 {
			if v != 0 {
				v = 1
			}
		}
		return p.sock(16, id, key, v, 0)
	}
	if p.copyin(length, 0, 4) < 0 {
		return -14
	}
	limit := uint64(uint32(p.word(0)))
	if fixed < 0 {
		fixed = p.sock(17, id, key, 0, 0)
		if fixed < 0 {
			return fixed
		}
	}
	if key == 7 || key == 8 {
		if fixed == 0 {
			fixed = 60 * 1024
			if domain == 1 {
				fixed = 16384
			}
		}
	}
	if size == 16 {
		p.set(0, uint64(fixed)/1000000000)
		p.set(8, uint64(fixed)%1000000000/1000)
	} else {
		p.set(0, uint64(fixed))
	}
	if size > limit {
		size = limit
	}
	if size != 0 && p.copyout(val, 0, size) < 0 {
		return -14
	}
	p.set(0, size)
	return p.copyout(length, 0, 4)
}

func (p *page) netStat(key uint64) int64 { return p.sock(14, key, 0, 0, 0) }

func (p *page) ifAddress(offset, ip uint64, loop bool) {
	for i := uint64(0); i < 40; i += 8 {
		p.set(offset+i, 0)
	}
	if loop {
		p.text(offset, "lo")
		ip = 0x7f000001
	} else {
		p.text(offset, "eth0")
	}
	p.put(offset+16, 2)
	p.putBE(offset+20, 4, ip)
}

// Linux LP64 uses 40-byte ifreq entries. Network configuration changes
// require an effective uid of zero and are validated by the network owner.
func (p *page) socketIOCTL(t *task, fd, cmd, arg uint64) int64 {
	if fdCheck := p.files(31, fd, 0, 0, 0); fdCheck < 0 {
		return fdCheck
	}
	ip := p.netStat(2)
	if ip < 0 {
		return ip
	}
	prefix := p.netStat(3)
	if prefix < 0 {
		return prefix
	}
	if cmd == 0x8912 {
		if p.copyin(arg, 0, 16) < 0 {
			return -14
		}
		size, ptr := uint64(uint32(p.word(0))), p.word(8)
		if ptr == 0 {
			size = 80
		} else {
			if size > 80 {
				size = 80
			}
			size = size / 40 * 40
			p.ifAddress(0, uint64(ip), true)
			p.ifAddress(40, uint64(ip), false)
			if size != 0 && p.copyout(ptr, 0, size) < 0 {
				return -14
			}
		}
		p.set(0, size)
		return p.copyout(arg, 0, 4)
	}
	if cmd == 0x890b || cmd == 0x890c {
		if t.euid != 0 {
			return -1
		}
		if p.copyin(arg, 0, 120) < 0 {
			return -14
		}
		if p.be(12, 4) != 0 || p.be(44, 4) != 0 {
			return -95
		}
		gateway := p.be(28, 4)
		if cmd == 0x890c {
			gateway = 0
		}
		return p.sock(15, uint64(ip), uint64(prefix), gateway, uint64(p.netStat(5)))
	}
	if p.copyin(arg, 0, 40) < 0 {
		return -14
	}
	loop := p.get(0) == 'l' && p.get(1) == 'o' && p.get(2) == 0
	eth := p.get(0) == 'e' && p.get(1) == 't' && p.get(2) == 'h' && p.get(3) == '0' && p.get(4) == 0
	if cmd == 0x8910 {
		idx := uint32(p.word(16))
		if idx != 1 && idx != 2 {
			return -19
		}
		loop = idx == 1
		eth = idx == 2
	}
	if !loop && !eth {
		return -19
	}
	if loop {
		ip = 0x7f000001
		prefix = 8
	}
	mask := uint64(uint32(0xffffffff << (32 - uint64(prefix))))
	switch cmd {
	case 0x8910:
		p.zero(16)
		if loop {
			p.text(0, "lo")
		} else {
			p.text(0, "eth0")
		}
	case 0x8913:
		v := uint64(0x49)
		if eth {
			v = 0x1003
			if p.netStat(0) == 1 {
				v |= 0x40
			}
		}
		p.set(16, v)
	case 0x8915, 0x8919, 0x891b:
		v := uint64(ip)
		if cmd == 0x8919 {
			v |= ^mask
		}
		if cmd == 0x891b {
			v = mask
		}
		p.set(16, 2)
		p.set(24, 0)
		p.putBE(20, 4, v)
	case 0x8921:
		if loop {
			p.set(16, 65536)
		} else {
			p.set(16, uint64(p.netStat(12)))
		}
	case 0x8927:
		p.set(16, 772)
		p.set(24, 0)
		if eth {
			p.set(16, 1|uint64(p.netStat(1))<<16)
		}
	case 0x8942: // SIOCGIFTXQLEN: both interfaces submit directly.
		p.set(16, 0)
	case 0x8933:
		if loop {
			p.set(16, 1)
		} else {
			p.set(16, 2)
		}
	default:
		return -25
	}
	return p.copyout(arg, 0, 40)
}
