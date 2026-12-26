package guest

import "unsafe"

// UnixSocket owns endpoints. The file service alone installs and closes
// descriptors, including the two independently transferable ends of a pair.
func installFD(p *[32]uint64, id, kind uint64) uint64 {
	fd := call(p[0], 9, 30, id, kind, 0, 0)
	if int64(fd) < 0 {
		call(p[0], 13, 2, id, 0, 0, 0)
	}
	return fd
}
func (w *residentWindow) socket(p *[32]uint64) uint64 {
	g, op, n, fd := p[0], p[4], p[5], narrow(p, 8)
	if op == 1 || op == 2 {
		if n != 12+op*8 {
			return errInvalid
		}
		family, kind, protocol := fd, narrow(p, 12), narrow(p, 16)
		if family != 2 && family != 1 {
			return ^uint64(96)
		}
		if kind & ^uint64(0x8080f) != 0 || (kind&15 != 1 && !(op == 2 && kind&15 == 2)) || (protocol != 0 && !(family == 2 && protocol == 6)) {
			return errUnsupported
		}
		method := uint64(1)
		if op == 2 {
			if family != 1 {
				return errUnsupported
			}
			method = 19
		}
		pair := call(g, 13, method, family, kind&15, p[1], 0)
		if int64(pair) < 0 {
			return pair
		}
		a := installFD(p, uint64(uint32(pair)), kind)
		if op == 1 {
			return a
		}
		if int64(a) < 0 {
			call(g, 13, 2, pair>>32, 0, 0, 0)
			return a
		}
		b := installFD(p, pair>>32, kind)
		if int64(b) < 0 {
			call(g, 9, 2, a, 0, 0, 0)
			return b
		}
		*(*uint64)(residentPtr(w[2])) = a | b<<32
		if call(g, 0, 2, scalar(p, 20), w[2], 8, 0) != 0 {
			call(g, 9, 2, a, 0, 0, 0)
			call(g, 9, 2, b, 0, 0, 0)
			return errFault
		}
		return 0
	}
	if n < 12 {
		return errInvalid
	}
	id := call(g, 9, 31, fd, 0, 0, 0)
	if int64(id) < 0 {
		return id
	}
	switch op {
	case 3, 4:
		if n != 24 || narrow(p, 20) != 16 {
			return errInvalid
		}
		if call(g, 0, 1, scalar(p, 12), w[2], 16, 0) != 0 {
			return errFault
		}
		buf := (*[16]byte)(residentPtr(w[2]))
		if buf[0] != 2 || buf[1] != 0 {
			return ^uint64(96)
		}
		addr := uint64(buf[2])<<8 | uint64(buf[3])
		for i := 4; i < 8; i++ {
			addr |= uint64(buf[i]) << uint(16+8*(7-i))
		}
		return call(g, 13, op, id, addr, 0, 0)
	case 5:
		if n == 16 {
			return call(g, 13, 11, id, narrow(p, 12), 0, 0)
		}
	case 6, 7:
		if n != 32 {
			return errInvalid
		}
		flags, peer := narrow(p, 28), narrow(p, 28)
		if op == 6 {
			if flags&^uint64(0x80800) != 0 {
				return errInvalid
			}
			id = call(g, 13, 12, id, 0, 0, 0)
			if int64(id) < 0 {
				return id
			}
			peer = 1
		}
		if scalar(p, 12) != 0 {
			rc := w.socketName(g, id, peer, scalar(p, 12), scalar(p, 20))
			if int64(rc) < 0 {
				if op == 6 {
					call(g, 13, 2, id, 0, 0, 0)
				}
				return rc
			}
		}
		if op == 6 {
			return installFD(p, id, flags)
		}
		return 0
	case 8:
		if n == 40 {
			return w.option(p, id)
		}
	case 9, 10:
		if (op == 9 && n != 44) || (op == 10 && n != 48) {
			return errInvalid
		}
		va, size, flags := scalar(p, 12), scalar(p, 20), narrow(p, 28)
		if scalar(p, 32) != 0 {
			return errUnsupported
		}
		if op == 9 {
			if flags&^uint64(0x4040) != 0 {
				return errUnsupported
			}
			if size == 0 {
				// Preserve empty datagrams. A zero-length write(2) is distinct.
				return call(g, 9, 58, fd, 0, flags, 0)
			}
			return w.io(p, 4, fd, va, size, 0)
		}
		if flags&^uint64(0x62) != 0 || w[3] < 8 {
			return errUnsupported
		}
		// Files owns pending SCM_RIGHTS and the stream cursor. PEEK must
		// not advance either. MSG_TRUNC can return more than was copied.
		if size > w[3]-8 {
			size = w[3] - 8
		}
		rc := call(g, 9, 45, fd, size, flags, 0)
		if int64(rc) < 0 {
			return rc
		}
		amount := uint64(uint32(rc))
		copied := amount
		if copied > size {
			if flags&32 == 0 {
				return errFault
			}
			copied = size
		}
		if copied != 0 && call(g, 0, 2, va, w[2], copied, 0) != 0 {
			return errFault
		}
		return amount
	case 11:
		if n == 28 && narrow(p, 24) < 2 {
			return w.message(p, fd)
		}
	case 13:
		if n == 16 {
			return call(g, 9, 28, fd, narrow(p, 12), 0, 0)
		}
	default:
		return errUnsupported
	}
	return errInvalid
}

func (w *residentWindow) socketName(g, id, peer, addr, lenptr uint64) uint64 {
	if peer > 1 {
		return errInvalid
	}
	info := call(g, 13, 20, id, 0, 0, 0)
	if info&255 != 2 {
		return ^uint64(96)
	}
	value := call(g, 13, 8, id, peer, 0, 0)
	if int64(value) < 0 {
		return value
	}
	if call(g, 0, 1, lenptr, w[2], 4, 0) != 0 {
		return errFault
	}
	n := uint64(*(*uint32)(residentPtr(w[2])))
	if n > 16 {
		n = 16
	}
	b := (*[16]byte)(residentPtr(w[2]))
	for i := range b {
		b[i] = 0
	}
	b[0], b[2], b[3] = 2, byte(value>>8), byte(value)
	for i := 4; i < 8; i++ {
		b[i] = byte(value >> uint(16+8*(7-i)))
	}
	if n != 0 && call(g, 0, 2, addr, w[2], n, 0) != 0 {
		return errFault
	}
	*(*uint32)(residentPtr(w[2])) = 16
	return call(g, 0, 2, lenptr, w[2], 4, 0)
}

func (w *residentWindow) option(p *[32]uint64, id uint64) uint64 {
	g, level, name, ptr, length, action := p[0], narrow(p, 12), narrow(p, 16), scalar(p, 20), scalar(p, 28), narrow(p, 36)
	key := uint64(0)
	if level == 1 {
		switch name {
		case 3:
			if action != 1 {
				return errInvalid
			}
			key = 0 // SO_TYPE is immutable.
		case 2:
			key = 6
		case 7:
			key = 7
		case 8:
			key = 8
		case 9:
			key = 2
		case 15:
			key = 9
		}
	} else if level == 6 && name == 1 {
		key = 1
	}
	if key == 0 && !(level == 1 && name == 3) {
		return ^uint64(91)
	}
	if action == 0 {
		if length < 4 {
			return errInvalid
		}
		if call(g, 0, 1, ptr, w[2], 4, 0) != 0 {
			return errFault
		}
		value := uint64(*(*uint32)(residentPtr(w[2])))
		if (key == 6 || key == 9) && value != 0 {
			value = 1
		}
		return call(g, 13, 16, id, key, value, 0)
	}
	if action != 1 {
		return errInvalid
	}
	if call(g, 0, 1, length, w[2], 4, 0) != 0 {
		return errFault
	}
	n := *(*uint32)(residentPtr(w[2]))
	if n > 4 {
		n = 4
	}
	var value uint64
	if key == 0 {
		value = call(g, 13, 20, id, 0, 0, 0)
		if int64(value) >= 0 {
			value >>= 8
		}
	} else {
		value = call(g, 13, 17, id, key, 0, 0)
	}
	if int64(value) < 0 {
		return value
	}
	*(*uint32)(residentPtr(w[2])) = uint32(value)
	if n > 0 && call(g, 0, 2, ptr, w[2], uint64(n), 0) != 0 {
		return errFault
	}
	*(*uint32)(residentPtr(w[2])) = n
	return call(g, 0, 2, length, w[2], 4, 0)
}

// LP64 msghdr, iovec and cmsghdr snapshots. Stream channel messages accept one
// iovec and at most one SCM_RIGHTS entry. UnixFiles retains the open object
// while queued and installs the receiver's descriptor before returning it.
var msgHeader [7]uint64
var msgVector [2]uint64
var msgControl [3]uint64

func (w *residentWindow) message(p *[32]uint64, fd uint64) uint64 {
	g, addr, flags, receive := p[0], scalar(p, 12), narrow(p, 20), narrow(p, 24) != 0
	header := uint64(uintptr(unsafe.Pointer(&msgHeader)))
	vector := uint64(uintptr(unsafe.Pointer(&msgVector)))
	control := uint64(uintptr(unsafe.Pointer(&msgControl)))
	if call(g, 0, 1, addr, header, 56, 0) != 0 {
		return errFault
	}
	if msgHeader[0] != 0 || uint32(msgHeader[3]) != 1 || flags&^uint64(0x40004040) != 0 {
		return errUnsupported
	}
	if call(g, 0, 1, msgHeader[2], vector, 16, 0) != 0 {
		return errFault
	}
	buf, size, ctl, space := msgVector[0], msgVector[1], msgHeader[4], uint64(uint32(msgHeader[5]))
	if size > w[3]-8 {
		return ^uint64(89)
	}
	if !receive {
		if size != 0 && call(g, 0, 1, buf, w[2], size, 0) != 0 {
			return errFault
		}
		if space == 0 {
			return call(g, 9, 4, fd, size, 0, 0)
		}
		if space < 20 || space > 24 {
			return errInvalid
		}
		if call(g, 0, 1, ctl, control, 20, 0) != 0 {
			return errFault
		}
		if msgControl[0] != 20 || msgControl[1] != 0x100000001 {
			return errUnsupported
		}
		return call(g, 9, 44, fd, size, flags&0x40, uint64(uint32(msgControl[2])))
	}
	options := uint64(0)
	if ctl != 0 && space >= 20 {
		options = 1
	}
	if flags&0x40000000 != 0 {
		options |= 2
	}
	rc := call(g, 9, 45, fd, size, flags&0x40, options)
	if int64(rc) < 0 {
		return rc
	}
	amount, right := uint64(uint32(rc)), rc>>32
	msgHeader[1], msgHeader[5], msgHeader[6] = 0, 0, 0
	ok := amount <= size && (amount == 0 || call(g, 0, 2, buf, w[2], amount, 0) == 0)
	if right == 129 {
		msgHeader[6] = 8
	} else if right != 0 {
		msgControl = [3]uint64{20, 0x100000001, right - 1}
		if space > 24 {
			space = 24
		}
		ok = ok && space >= 20 && call(g, 0, 2, ctl, control, space, 0) == 0
		msgHeader[5] = space
	}
	if !ok || call(g, 0, 2, addr, header, 56, 0) != 0 {
		if right > 0 && right <= 128 {
			call(g, 9, 2, right-1, 0, 0, 0)
		}
		return errFault
	}
	return amount
}
