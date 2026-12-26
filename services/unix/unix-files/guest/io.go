package guest

func (o *description) stat(p *page) uint64 {
	if o.kind == treeKind {
		s := &mountContexts[o.parent]
		p.synthetic(0)
		p[8], p[9], p[13] = 1, 0040000|s.mode, 2
		return 0
	}
	if o.kind == contextKind || o.kind == notifyKind || o.kind == signalKind || o.kind == eventKind || o.kind == epollKind || o.kind == pidKind || o.kind == ringKind {
		p.synthetic(0)
		p[8], p[9] = 0, 0600
		return 0
	}
	if o.kind == socketKind {
		p.synthetic(0)
		// sockfs descriptions and the pathname backing a bind must never
		// share an inode number, even when a handle equals a disk inode.
		p[8], p[9] = 1<<62|o.inode, 0140777
		return 0
	}
	if o.kind == pipe {
		if o.pathNode != 0 {
			return p.fs(4, o.pathNode, 0, 0, 0)
		}
		p.synthetic(0)
		p[8], p[9] = o.inode, 0010600
		return 0
	}
	if o.inode >= devNull && o.inode < ramBase {
		p.synthetic(o.inode)
		return 0
	}
	return p.fs(4, o.inode, 0, 0, 0)
}

func (o *description) seek(p *page, delta, whence uint64) uint64 {
	if o.kind == contextKind {
		return illegalSeek
	}
	if o.flags&pathOnly != 0 {
		return badFD
	}
	if o.kind == console || o.kind == pipe || o.kind == socketKind || o.kind == notifyKind || o.kind == signalKind || o.kind == eventKind || o.kind == epollKind || o.kind == pidKind || o.kind == ringKind {
		return illegalSeek
	}
	if o.inode >= devNull && o.inode <= devURandom {
		return 0
	}
	base := uint64(0)
	switch whence {
	case 0:
	case 1:
		base = o.offset
	case 2:
		if err := o.stat(p); int64(err) < 0 {
			return err
		}
		base = p[10]
	default:
		return invalid
	}
	if int64(base+delta) < 0 {
		return invalid
	}
	o.offset = base + delta
	return o.offset
}

func (o *description) transfer(p *page, op, count, position, appendFlags uint64) uint64 {
	if o.kind == contextKind {
		if op == 3 {
			return ^uint64(60)
		}
		return badFD
	}
	writing := op == 4 || op == 19
	explicit := op >= 18
	// Linux RWF_APPEND and RWF_NOAPPEND are per-call overrides. Never
	// mutate the open description shared by dup and fork.
	if appendFlags != 0 && (!writing || appendFlags != 0x10 && appendFlags != 0x20) {
		return invalid
	}
	if o.flags&pathOnly != 0 || writing && o.flags&3 == 0 || !writing && o.flags&3 == 1 {
		return badFD
	}
	if count > p[3] {
		return fault
	}
	if o.kind == directory {
		return isDir
	}
	if explicit && (o.kind == console || o.kind == pipe || o.kind == socketKind || o.kind == notifyKind || o.kind == signalKind || o.kind == eventKind || o.kind == epollKind || o.kind == pidKind || o.kind == ringKind) {
		return illegalSeek
	}
	if explicit && int64(position) < 0 {
		return invalid
	}
	if o.revoked {
		if writing && count != 0 {
			return ^uint64(4) // EIO
		}
		return 0
	}
	if o.kind == epollKind || o.kind == pidKind || o.kind == ringKind {
		return invalid
	}
	if o.kind == notifyKind {
		return notifications[o.inode].read(p, count)
	}
	if o.kind == signalKind {
		if writing {
			return invalid
		}
		return o.readSignals(p, count)
	}
	if o.kind == eventKind {
		return o.counterIO(p, writing, count)
	}
	if count == 0 {
		return 0
	}
	if o.kind == socketKind {
		flags := uint64(0)
		if o.flags&nonblock != 0 {
			flags = 0x40
		}
		if writing {
			return o.sendStream(p, count, flags)
		}
		if count > p[3]-8 {
			count = p[3] - 8
		}
		rc := o.receiveRight(p, nil, count, flags, 0)
		if int64(rc) < 0 {
			return rc
		}
		return uint64(uint32(rc))
	}
	if o.kind == pipe {
		if writing {
			return p.ipc(3, o.inode, count, 0)
		}
		return p.ipc(2, o.inode, count, 0)
	}
	if o.pty() {
		op := uint64(9)
		if writing {
			op++
		}
		return call(p[0], 10, op, number(o.inode), o.side(), count, (o.flags&nonblock)>>11)
	}
	if o.kind == console || o.inode == devKmsg {
		if o.inode == devKmsg && !writing {
			return ^uint64(10)
		}
		if writing {
			return call(p[0], terminal, 2, count, 0, 0, 0)
		}
		return call(p[0], terminal, 1, count, (o.flags&nonblock)>>11, 0, 0)
	}
	if o.inode >= devNull && o.inode <= devURandom {
		if writing {
			return count
		}
		if o.inode == devRandom || o.inode == devURandom {
			return call(p[0], 0, 10, 0, count, 0, 0)
		}
		if o.inode == devNull {
			return 0
		}
		for i := uint64(0); i < count; i++ {
			p.data()[i] = 0
		}
		return count
	}
	if !explicit {
		position = o.offset
	}
	var n uint64
	if o.inode == devVda {
		if writing {
			return readOnly
		}
		n = call(p[0], 0, 21, position, count, 0, 0)
	} else if o.inode >= devNull && o.inode < ramBase {
		if writing {
			return p.writeReport(o.inode, count)
		}
		n = o.status(p, position, count)
	} else {
		action := uint64(3)
		if writing {
			action = 6
			if appendFlags == 0x10 || appendFlags == 0 && o.flags&appendMode != 0 {
				if err := o.stat(p); int64(err) < 0 {
					return err
				}
				position = p[10]
			}
		}
		n = p.fs(action, o.inode, position, count, 0)
	}
	if int64(n) < 0 {
		return n
	}
	if n > count {
		return ioError
	}
	if !explicit {
		o.offset = position + n
	}
	return n
}

// One naturally aligned linux_dirent64 per call. Do not advance the shared
// cookie when the caller has insufficient space for the next record.
func (o *description) dents(p *page, count uint64) uint64 {
	if o.flags&pathOnly != 0 {
		return badFD
	}
	if o.kind != directory {
		return notDir
	}
	if count > p[3] {
		return fault
	}
	var n uint64
	if o.inode >= devNull && o.inode < ramBase {
		n = p.virtualEntry(o.inode, o.offset)
	} else {
		n = p.fs(5, o.inode, o.offset, 0, 0)
	}
	if int64(n) <= 0 {
		return n
	}
	if n > 255 || p[7] <= o.offset {
		return ioError
	}
	size := (19 + n + 1 + 7) &^ 7
	if size > count {
		return invalid
	}
	b := p.data()
	for i := n; i > 0; i-- {
		b[18+i] = b[i-1]
	}
	for i := 19 + n; i < size; i++ {
		b[i] = 0
	}
	for i := uint64(0); i < 8; i++ {
		b[i] = byte(p[8] >> (8 * i))
		b[8+i] = byte(p[7] >> (8 * i))
	}
	b[16], b[17], b[18] = byte(size), byte(size>>8), byte(p[9]>>12)
	o.offset = p[7]
	return size
}

func (o *description) ioctl(p *page, request, size uint64) uint64 {
	if o.flags&pathOnly != 0 {
		return badFD
	}
	if size > p[3] {
		return fault
	}
	if o.revoked {
		if request == 0x5410 { // TIOCSPGRP
			return ^uint64(24)
		}
		return ^uint64(4)
	}
	if request == 0x5452 {
		if size < 4 {
			return fault
		}
		return o.asyncControl(p, 4, p.data().load64(0)&0xffffffff)
	}
	if request == 0x5421 {
		if size < 4 {
			return fault
		}
		if p.data().load64(0)&0xffffffff != 0 {
			o.flags |= nonblock
		} else {
			o.flags &^= nonblock
		}
		return 0
	}
	if o.pty() {
		return call(p[0], 10, 12, number(o.inode), o.side(), request, size)
	}
	if o.kind == console {
		return call(p[0], terminal, 3, request, size, 0, 0)
	}
	if (o.kind == socketKind || o.kind == pipe || o.kind == notifyKind) && request == 0x541b {
		if size < 4 {
			return fault
		}
		var n uint64
		if o.kind == notifyKind {
			q := &notifications[o.inode]
			for i := uint64(0); i < q.count; i++ {
				n += 16
				if size := q.events[(q.head+i)%33].name.n; size != 0 {
					n += (size + 16) &^ 15
				}
			}
		} else if o.kind == socketKind {
			n = p.socket(18, o.inode, 0, 0, 0)
		} else {
			n = p.ipc(6, o.inode, 0, 0)
		}
		if int64(n) < 0 {
			return n
		}
		for i := uint64(0); i < 4; i++ {
			p.data()[i] = byte(n >> (i * 8))
		}
		return 0
	}
	return ^uint64(24) // ENOTTY
}
