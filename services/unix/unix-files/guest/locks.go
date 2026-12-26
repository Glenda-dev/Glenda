package guest

// flock ownership follows the open description, including through dup and
// fork. POSIX byte locks belong to the calling process and disappear on the
// first close of any descriptor for the inode by that process.
const (
	wouldBlock = ^uint64(10)
	noLocks    = ^uint64(36)
)

func (o *description) flock(flags uint64) uint64 {
	if o.flags&pathOnly != 0 {
		return badFD
	}
	if o.kind != regular && o.kind != directory {
		return invalid
	}
	mode := flags &^ 4
	if mode == 8 {
		o.lock = 0
		return 0
	}
	if mode != 1 && mode != 2 {
		return invalid
	}
	if o.lock == mode {
		return 0
	}
	// Conversion releases the old lock before waiting for the new mode.
	o.lock = 0
	for j := 1; j < len(objects); j++ {
		q := &objects[j]
		if q.refs != 0 && q.inode == o.inode && q.lock != 0 && (q.lock == 2 || mode == 2) {
			return wouldBlock
		}
	}
	o.lock = mode
	return 0
}

type regionLock struct{ inode, slot, pid, start, end, kind uint64 }

var locks [1024]regionLock

// Slots 1..64 identify process file tables. Description indices occupy
// a disjoint range and cannot be reused until release drops their locks.
var holdsLocks [len(tasks) + len(objects)]bool

func ofdOwner(index uint16) uint64 { return uint64(len(tasks)) + uint64(index) }

func dropLocks(slot, inode uint64) {
	if !holdsLocks[slot] {
		return
	}
	holdsLocks[slot] = false
	for i := 0; i < len(locks); i++ {
		if locks[i].slot == slot && locks[i].inode == inode {
			locks[i].slot = 0
		} else if locks[i].slot == slot {
			holdsLocks[slot] = true
		}
	}
}
func addLock(inode, slot, pid, start, end, kind uint64) {
	for i := 0; i < len(locks); i++ {
		if locks[i].slot == 0 {
			holdsLocks[slot] = true
			locks[i] = regionLock{inode, slot, pid, start, end, kind}
			return
		}
	}
}
func (b *buffer) load64(pos uint64) uint64 {
	var v uint64
	for j := uint64(0); j < 8; j++ {
		v |= uint64(b[pos+j]) << (j * 8)
	}
	return v
}
func (b *buffer) store64(pos, v uint64) {
	for j := uint64(0); j < 8; j++ {
		b[pos+j] = byte(v >> (j * 8))
	}
}

// Intervals are half-open. A zero length extends to the end of the signed
// offset range. Reserve room for a possible split before changing any locks.
func (o *description) recordLock(p *page, cmd uint64, index uint16) uint64 {
	if o.flags&pathOnly != 0 {
		return badFD
	}
	slot, pid := p[21], p.pid()
	b := p.data()
	if cmd >= 36 && cmd <= 38 {
		// Linux struct flock requires l_pid == 0 for every OFD request.
		if uint32(b.load64(24)) != 0 {
			return invalid
		}
		slot, pid = ofdOwner(index), uint64(0xffffffff)
		cmd -= 31
	}
	if cmd < 5 || cmd > 7 || o.kind != regular {
		return invalid
	}
	kind := uint64(b[0]) | uint64(b[1])<<8
	if kind > 2 || kind == 2 && cmd == 5 {
		return invalid
	}
	if cmd != 5 && (kind == 0 && o.flags&3 == 1 || kind == 1 && o.flags&3 == 0) {
		return badFD
	}
	start, size := b.load64(8), b.load64(16)
	switch uint16(b[2]) | uint16(b[3])<<8 {
	case 0:
	case 1:
		start += o.offset
	case 2:
		if rc := o.stat(p); int64(rc) < 0 {
			return rc
		}
		start += p[10]
	default:
		return invalid
	}
	if int64(start) < 0 {
		return invalid
	}
	end := uint64(1 << 63)
	if int64(size) < 0 {
		end, start = start, start+size
		if int64(start) < 0 {
			return invalid
		}
	} else if size != 0 {
		end = start + size
		if end > 1<<63 {
			return ^uint64(74)
		}
	}
	free, need := 0, 0
	if kind != 2 {
		need++
	}
	conflict := 0
	for i := 0; i < len(locks); i++ {
		l := &locks[i]
		if l.slot == 0 {
			free++
			continue
		}
		if l.inode != o.inode || l.start >= end || start >= l.end {
			continue
		}
		if l.slot == slot {
			if l.start < start && l.end > end {
				need++
			}
			if l.start >= start && l.end <= end {
				free++
			}
		} else if kind != 2 && (kind == 1 || l.kind == 1) {
			if cmd != 5 {
				return wouldBlock
			}
			if conflict == 0 || locks[conflict-1].start > l.start {
				conflict = i + 1
			}
		}
	}
	if cmd == 5 {
		if conflict == 0 {
			b[0], b[1] = 2, 0
			return 0
		}
		l := &locks[conflict-1]
		b.store64(0, l.kind)
		b.store64(8, l.start)
		size = l.end - l.start
		if l.end == 1<<63 {
			size = 0
		}
		b.store64(16, size)
		b.store64(24, l.pid)
		return 0
	}
	if need > free {
		return noLocks
	}
	for i := 0; i < len(locks); i++ {
		l := &locks[i]
		if l.slot != slot || l.inode != o.inode || l.start >= end || start >= l.end {
			continue
		}
		if l.start < start {
			if l.end > end {
				addLock(l.inode, l.slot, l.pid, end, l.end, l.kind)
			}
			l.end = start
		} else if l.end > end {
			l.start = end
		} else {
			l.slot = 0
		}
	}
	if kind != 2 {
		for i := 0; i < len(locks); i++ {
			l := &locks[i]
			if l.slot != slot || l.inode != o.inode || l.kind != kind {
				continue
			}
			if l.end == start {
				start = l.start
				l.slot = 0
			}
			if l.start == end {
				end = l.end
				l.slot = 0
			}
		}
		addLock(o.inode, slot, pid, start, end, kind)
	}
	return 0
}
