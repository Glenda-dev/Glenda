package guest

const communication = 11

func (p *page) ipc(op, id, b, c uint64) uint64 {
	return call(p[0], communication, op, id, b, c, 0)
}

func (t *task) pipe2(p *page, flags uint64) uint64 {
	if flags&^(nonblock|closeExec) != 0 {
		return invalid
	}
	reader := t.free(0)
	if reader == tooMany {
		return tooMany
	}
	writer := t.free(reader + 1)
	if writer == tooMany {
		return tooMany
	}
	id := p.ipc(1, 0, 0, 0)
	if int64(id) < 0 {
		return id
	}
	// The object table has one slot per possible descriptor. Both installs
	// are infallible once the two free descriptors have been found.
	t.install(reader, pipe, id, flags, p[21])
	t.install(writer, pipe, id, flags|1, p[21])
	return reader | writer<<32
}

func (t *task) poll(p *page, num, events, slot uint64) uint64 {
	if int64(num) < 0 {
		return 0
	}
	if num >= limit || t.files[num].index == 0 {
		return 0x20
	}
	o := &objects[t.files[num].index]
	if o.flags&pathOnly != 0 {
		return 0x20
	}
	if o.kind == epollKind {
		if events&1 == 0 {
			return 0
		}
		return pollSets[o.inode].scan(p, slot, 0)
	}
	return o.level(p, events, slot)
}

func (o *description) level(p *page, events, slot uint64) uint64 {
	count := events >> 16
	events &= 65535
	if o.revoked {
		return 0x18 | (events & 0x145) // ERR | HUP plus requested read/write bits
	}
	if count != 0 && o.flags&nonblock != 0 {
		return events
	}
	switch o.kind {
	case ringKind:
		if o.owner == 0 {
			return 8
		}
		if tableOwner[slot] != 0 {
			slot = tableOwner[slot]
		}
		if slot != o.owner {
			return ^uint64(0)
		}
		return o.offset & (events | 8)
	case notifyKind:
		if notifications[o.inode].count != 0 {
			return events & 0x41
		}
		return 0
	case signalKind:
		if events&1 == 0 {
			return 0
		}
		return call(p[0], 8, 21, slot, o.offset, 0, 0)
	case pidKind:
		return o.pidReady(p, events)
	case eventKind:
		return o.counterReady() & events
	case socketKind:
		return p.socket(7, o.inode, events, 0, 0)
	case pipe:
		ready := p.ipc(5, o.inode, o.flags&1, events)
		if int64(ready) < 0 {
			return ready
		}
		if o.flags&3 == 2 {
			write := p.ipc(5, o.inode, 1, events)
			if int64(write) < 0 {
				return write
			}
			ready |= write
		} else if ready&0x10 != 0 && o.pathNode != 0 && o.offset != 0 {
			// A read-only nonblocking open reports EOF immediately but no
			// HUP until a writer has actually joined and left this FIFO.
			connected := p.ipc(10, o.inode, 0, o.offset-1)
			if int64(connected) < 0 {
				return connected
			}
			if connected == 0 {
				ready &^= 0x10
			} else {
				o.offset = 0
			}
		}
		// A write of at most PIPE_BUF bytes cannot make partial progress.
		if ready == 4 && count > 1 && count <= 4096 {
			used := p.ipc(6, o.inode, 0, 0)
			if int64(used) < 0 {
				return used
			}
			if used > 8192-count {
				return 0
			}
		}
		return ready
	case console:
		if count != 0 && events == 1 {
			events |= count<<16 | slot<<32
		}
		if o.pty() {
			return call(p[0], 10, 11, number(o.inode), o.side(), events, 0)
		}
		return call(p[0], terminal, 4, events, 0, 0, 0)
	}
	if o.inode == devKmsg {
		return events & 4
	}
	return events & 0x145
}
