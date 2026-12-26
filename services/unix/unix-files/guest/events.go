package guest

// The counter and semaphore mode belong to the open description, so dup
// and fork observe one value. Poll sets use a separate bounded pool.
const (
	eventKind = 7
	epollKind = 8
	oneShot   = 1 << 30
	edge      = 1 << 31
)

func (t *task) eventfd(init, flags, slot uint64) uint64 {
	if flags & ^uint64(closeExec|nonblock|1) != 0 {
		return invalid
	}
	fd := t.free(0)
	if fd == tooMany {
		return fd
	}
	if rc := t.install(fd, eventKind, flags&1, 2|flags&^1, slot); rc != fd {
		return rc
	}
	objects[t.files[fd].index].offset = uint64(uint32(init))
	return fd
}

func (o *description) counterIO(p *page, writing bool, count uint64) uint64 {
	if count < 8 || writing && count != 8 {
		return invalid
	}
	if writing {
		n := p.data().load64(0)
		if n == ^uint64(0) {
			return invalid
		}
		if n > ^uint64(1)-o.offset {
			return wouldBlock
		}
		o.offset += n
	} else {
		n := o.offset
		if n == 0 {
			return wouldBlock
		}
		if o.inode != 0 {
			n = 1
		}
		o.offset -= n
		p.data().store64(0, n)
	}
	return 8
}

func (o *description) counterReady() uint64 {
	var ready uint64
	if o.offset != 0 {
		ready |= 1
	}
	if o.offset < ^uint64(1) {
		ready |= 4
	}
	return ready
}

// Registration identity includes both the descriptor number and the open
// description. The latter can outlive that number through a duplicate.
type interest struct {
	key, data uint64
	mask      uint32
	last, fd  uint16
}

type pollSet struct {
	active bool
	next   uint16
	items  [limit]interest
}

var pollSets [16]pollSet

// This is a hint, not an authority. Stale bits left by DEL or last close
// are harmless and cleared whenever a description index is reused.
var edgeSets [len(objects)]uint16

// A drain and a refill may both happen between epoll_wait calls. Observe
// the falling edge immediately after I/O so the next rise isn't lost.
func (o *description) rearm(p *page, slot uint64, index uint16) {
	o.rearmAfter(p, slot, index, 0)
}

func (o *description) rearmAfter(p *page, slot uint64, index uint16, pulse uint16) {
	key := o.generation<<16 | uint64(index)
	ready := o.level(p, 0x201f, slot)
	if int64(ready) < 0 {
		return
	}
	var active uint16
	for j := range pollSets {
		s := &pollSets[j]
		if !s.active || edgeSets[index]&(1<<j) == 0 {
			continue
		}
		for i := range s.items {
			w := &s.items[i]
			if w.key == key && w.mask&edge != 0 {
				w.last &= uint16(ready) &^ pulse
				active |= 1 << j
			}
		}
	}
	edgeSets[index] = active
}

func (t *task) epollCreate(flags, slot uint64) uint64 {
	if flags & ^uint64(closeExec) != 0 {
		return invalid
	}
	fd := t.free(0)
	if fd == tooMany {
		return fd
	}
	for i := range pollSets {
		s := &pollSets[i]
		if !s.active {
			if rc := t.install(fd, epollKind, uint64(i), flags|2, slot); rc != fd {
				return rc
			}
			s.active = true
			s.next = 0
			for j := range s.items {
				s.items[j].key = 0
			}
			return fd
		}
	}
	return tableFull
}

func (w *interest) live() bool {
	if w.key != 0 {
		o := &objects[uint16(w.key)]
		if o.refs != 0 && o.generation == w.key>>16 {
			return true
		}
		w.key = 0
	}
	return false
}

func (t *task) epollCtl(p *page, ep *description, op, fd uint64) uint64 {
	if fd >= limit || t.files[fd].index == 0 {
		return badFD
	}
	if ep.kind != epollKind || op < 1 || op > 3 {
		return invalid
	}
	index := t.files[fd].index
	o := &objects[index]
	if o.kind == epollKind {
		return invalid // no nested poll sets
	}
	if o.kind == ringKind && op != 2 && (o.owner != p[21] || ep.owner != p[21]) {
		return ^uint64(0)
	}
	if o.kind != notifyKind && o.kind != ringKind && o.kind != eventKind && o.kind != signalKind && o.kind != pidKind && o.kind != pipe && o.kind != socketKind && o.kind != console {
		return ^uint64(0) // EPERM
	}
	key := o.generation<<16 | uint64(index)
	s := &pollSets[ep.inode]
	var item *interest
	for i := range s.items {
		w := &s.items[i]
		if !w.live() {
			if op == 1 && item == nil {
				item = w
			}
		} else if w.fd == uint16(fd) && w.key == key {
			if op == 1 {
				return exists
			}
			if op == 2 {
				w.key = 0
				return 0
			}
			item = w
			break
		}
	}
	if item == nil {
		if op == 1 {
			return ^uint64(27) // ENOSPC
		}
		return noEntry
	}
	mask := uint32(p.data().load64(0))
	if mask & ^uint32(edge|oneShot|0x201f) != 0 {
		return invalid
	}
	if mask&edge != 0 {
		edgeSets[index] |= 1 << ep.inode
	}
	*item = interest{key: key, fd: uint16(fd), mask: mask | 24, data: p.data().load64(8)}
	return 0
}

// A zero limit is a non-consuming readiness probe for Unix wait. Both
// targets use 16-byte epoll_event records with data at byte eight.
func (s *pollSet) scan(p *page, slot, max uint64) uint64 {
	n := uint64(0)
	start := int(s.next)
	for i := 0; i < limit; i++ {
		j := (start + i) % limit
		w := &s.items[j]
		if !w.live() || w.mask == 0 {
			continue
		}
		o := &objects[uint16(w.key)]
		mask := uint64(uint16(w.mask))
		ready := o.level(p, mask, slot)
		if int64(ready) < 0 {
			if n != 0 {
				break
			}
			return ready
		}
		ready &= mask
		w.last &= uint16(ready)
		ready &^= uint64(w.last)
		if ready == 0 {
			continue
		}
		if max == 0 {
			return 1
		}
		p.data().store64(n*16, ready)
		p.data().store64(n*16+8, w.data)
		if w.mask&oneShot != 0 {
			w.mask = 0
		} else if w.mask&edge != 0 {
			w.last |= uint16(ready)
		}
		s.next = uint16((j + 1) % limit)
		n++
		if n == max {
			break
		}
	}
	return n
}
