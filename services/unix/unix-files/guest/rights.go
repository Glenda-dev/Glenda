package guest

// Each queued right owns one reference to an open file description, never
// a sender's fd number. Positions are relative to the first unread byte.
// The single dispatcher serializes the peer snapshot, send and publication.
type streamRight struct {
	start, end uint64
	index      uint16
}
type rightQueue struct {
	id, count uint64
	items     [16]streamRight
}

// The low six bits of a UnixSocket handle identify its table slot. The
// generation in the rest of the handle must match before any delivery.
var streamRights [64]rightQueue

func (q *rightQueue) discard(p *page) uint64 {
	for q.count != 0 {
		item := &q.items[q.count-1]
		if rc := release(p, item.index); int64(rc) < 0 {
			return rc
		}
		q.count--
	}
	return 0
}

func (o *description) discardRights(p *page) uint64 {
	q := &streamRights[o.inode%64]
	if q.id == o.inode {
		return q.discard(p)
	}
	return 0
}

func (t *task) sendRight(p *page, socket *description, count, flags, fd uint64) uint64 {
	if socket.kind != socketKind {
		return ^uint64(87)
	}
	if fd >= limit || t.files[fd].index == 0 {
		return badFD
	}
	if count == 0 {
		return invalid
	}
	index := t.files[fd].index
	o := &objects[index]
	// Socket passing would require cycle collection. Never transfer
	// directory capabilities, pid handles, device access or poll sets.
	if o.flags&pathOnly != 0 || !(o.kind == pipe || o.pty() || o.kind == regular && o.inode < devNull) {
		return ^uint64(94)
	}
	target := p.socket(22, socket.inode, 0, 0, 0)
	if int64(target) < 0 {
		return target
	}
	id, start := uint64(uint32(target)), target>>32
	q := &streamRights[id%64]
	if q.count != 0 && q.id != id {
		return ioError
	}
	if q.count == uint64(len(q.items)) {
		return ^uint64(104)
	}
	sent := p.socket(5, socket.inode, count, 0, flags)
	if int64(sent) <= 0 {
		return sent
	}
	o.refs++
	q.id = id
	q.items[q.count] = streamRight{start, start + sent, index}
	q.count++
	socket.notifyReader(p)
	return sent
}

// The low word is the byte count. The high word is fd+1, zero for no
// control, or 129 for MSG_CTRUNC. Plain read discards any consumed right.
func (o *description) receiveRight(p *page, t *task, count, flags, options uint64) uint64 {
	if o.kind != socketKind {
		return ^uint64(87)
	}
	if options & ^uint64(3) != 0 || count > p[3]-8 {
		return invalid
	}
	q := &streamRights[o.inode%64]
	if q.id != o.inode || q.count == 0 {
		return p.socket(6, o.inode, count, flags, 0)
	}
	first := q.items[0]
	request := count
	if count > first.end {
		count = first.end
	}
	n := p.socket(6, o.inode, count, flags, 0)
	if int64(n) <= 0 {
		return n
	}
	if count != request {
		// The caller expects the optional address after its original
		// requested capacity, even when a control boundary shortened it.
		buf := p.data()
		size := buf.load64(count)
		if size > 108 || size > p[3]-8-request {
			size = 0
		}
		for i := size; i > 0; i-- {
			buf[request+7+i] = buf[count+7+i]
		}
		for i := uint64(0); i < 8; i++ {
			buf[request+i] = byte(size >> (8 * i))
		}
	}
	peek := flags&2 != 0
	var result uint64
	if n > first.start {
		dest := tooMany
		if t != nil && options&1 != 0 {
			dest = t.free(0)
		}
		if dest != tooMany {
			t.files[dest] = fd{index: first.index, cloexec: options&2 != 0}
			if peek {
				objects[first.index].refs++
			}
			result = dest + 1
		} else {
			result = limit + 1
			if !peek {
				pid, ids := p[16], p[17]
				if rc := release(p, first.index); int64(rc) < 0 {
					return rc
				}
				p[16], p[17] = pid, ids
			}
		}
		if !peek {
			q.count--
			for i := uint64(0); i < q.count; i++ {
				q.items[i] = q.items[i+1]
			}
		}
	}
	if !peek {
		for i := uint64(0); i < q.count; i++ {
			q.items[i].start -= n
			q.items[i].end -= n
		}
	}
	return n | result<<32
}
