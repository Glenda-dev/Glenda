package guest

// One queue per open description, shared by dup, fork and CLONE_FILES.
// The dispatcher serializes all operations, including namespace mutation.
const (
	notifyKind = 12
	notifyTag  = 1 << 60
	inDir      = 1 << 30
	inIgnored  = 0x8000
	inOverflow = 0x4000
)

type leaf struct {
	n uint64
	b [255]byte
}

func (l *leaf) set(b *buffer, pos, n uint64) {
	l.n = n
	for i := uint64(0); i < n; i++ {
		l.b[i] = b[pos+i]
	}
}
func (l *leaf) same(b *leaf) bool {
	if l.n != b.n {
		return false
	}
	for i := uint64(0); i < l.n; i++ {
		if l.b[i] != b.b[i] {
			return false
		}
	}
	return true
}
func (l *leaf) assign(b *leaf) {
	l.n = b.n
	for i := uint64(0); i < b.n; i++ {
		l.b[i] = b.b[i]
	}
}

type watch struct {
	id, node, mask uint64
	delayed        bool
}
type notice struct {
	wd, mask, cookie uint64
	name             leaf
}
type notifier struct {
	active            bool
	next, head, count uint64
	watches           [32]watch
	events            [33]notice // last free slot is reserved for IN_Q_OVERFLOW
}

var notifications [8]notifier
var watchCount, delayedWatches, moveCookie uint64
var emptyName, walkedName leaf

// Never substitute another description's pathname when a slot is recycled.
// An open beyond the bounded name cache produces explicit queue overflow
// for matching parent interests; direct inode delivery remains available.
var openNames [256]leaf

func (q *notifier) push(wd, mask, cookie uint64, name *leaf) {
	if q.count == 33 {
		return
	}
	if q.count != 0 {
		last := &q.events[(q.head+q.count-1)%33]
		if last.wd == wd && last.mask == mask && last.cookie == cookie && last.name.same(name) {
			return
		}
	}
	if q.count == 32 {
		wd, mask, cookie, name = 0xffffffff, inOverflow, 0, &emptyName
	}
	ev := &q.events[(q.head+q.count)%33]
	ev.wd, ev.mask, ev.cookie = wd, mask, cookie
	ev.name.assign(name)
	q.count++
}
func (q *notifier) remove(w *watch) {
	q.push(w.id, inIgnored, 0, &emptyName)
	w.forget()
}

func (w *watch) forget() {
	w.id = 0
	if w.delayed {
		w.delayed = false
		delayedWatches--
	}
	watchCount--
}
func (q *notifier) read(p *page, count uint64) uint64 {
	if q.count == 0 {
		return wouldBlock
	}
	b := p.data()
	var n uint64
	for q.count != 0 {
		ev := &q.events[q.head]
		size := uint64(0)
		if ev.name.n != 0 {
			size = (ev.name.n + 16) &^ 15
		}
		if n+16+size > count {
			if n == 0 {
				return invalid
			}
			break
		}
		b.store64(n, ev.wd|ev.mask<<32)
		b.store64(n+8, ev.cookie|size<<32)
		n += 16
		for i := uint64(0); i < size; i++ {
			b[n+i] = 0
			if i < ev.name.n {
				b[n+i] = ev.name.b[i]
			}
		}
		n += size
		q.head = (q.head + 1) % 33
		q.count--
	}
	return n
}

func (t *task) inotify(p *page, fd, op, mask, n uint64) uint64 {
	switch op {
	case 26:
		if fd != 0 || n != 0 || mask & ^uint64(closeExec|nonblock) != 0 {
			return invalid
		}
		fd = t.free(0)
		if fd == tooMany {
			return fd
		}
		for i := range notifications {
			q := &notifications[i]
			if q.active {
				continue
			}
			if r := t.install(fd, notifyKind, uint64(i), mask, p[21]); r != fd {
				return r
			}
			q.active = true
			q.next, q.head, q.count = 0, 0, 0
			return fd
		}
		return tooMany
	case 27, 28:
	default:
		return invalid
	}
	if fd >= limit || t.files[fd].index == 0 {
		return badFD
	}
	o := &objects[t.files[fd].index]
	if o.kind != notifyKind {
		return invalid
	}
	q := &notifications[o.inode]
	if op == 28 {
		if n != 0 || mask == 0 {
			return invalid
		}
		for i := range q.watches {
			w := &q.watches[i]
			if w.id == mask {
				q.remove(w)
				return 0
			}
		}
		return invalid
	}
	// ONLYDIR, DONT_FOLLOW, MASK_CREATE, MASK_ADD and ONESHOT.
	if mask&0xfff == 0 || mask & ^uint64(0xb3000fff) != 0 || mask&0x30000000 == 0x30000000 {
		return invalid
	}
	if n >= 4096 {
		return tooLong
	}
	if n == 0 {
		return noEntry
	}
	node, _ := p.walk(t.root, t.cwd, n, mask&0x2000000 == 0, false, false, 0)
	if int64(node) < 0 {
		return node
	}
	if !p.allowed(4) {
		return ^uint64(12)
	}
	kind := p[9] & 0170000
	if kind != 0040000 && mask&0x1000000 != 0 {
		return notDir
	}
	if node >= devNull && node < ramBase || kind != 0040000 && kind != 0100000 {
		return ^uint64(94)
	}
	var vacant *watch
	for i := range q.watches {
		w := &q.watches[i]
		if w.id == 0 {
			vacant = w
			continue
		}
		if w.node != node {
			continue
		}
		if mask&0x10000000 != 0 {
			return exists
		}
		if mask&0x20000000 != 0 {
			mask |= w.mask
		}
		w.mask = mask & 0x80000fff
		return w.id
	}
	if vacant == nil || q.next == 0x7fffffff {
		return noSpace
	}
	q.next++
	vacant.id, vacant.node, vacant.mask = q.next, node, mask&0x80000fff
	watchCount++
	return vacant.id
}

func emit(node, mask, cookie uint64, name *leaf) {
	if watchCount == 0 || node == 0 {
		return
	}
	for i := range notifications {
		q := &notifications[i]
		if !q.active {
			continue
		}
		for j := range q.watches {
			w := &q.watches[j]
			if w.id == 0 || w.node != node {
				continue
			}
			match := mask&w.mask&0xfff != 0
			if match {
				if name == nil {
					q.push(0xffffffff, inOverflow, 0, &emptyName)
				} else {
					q.push(w.id, mask, cookie, name)
				}
			}
			if mask&0x400 != 0 || match && w.mask>>31 != 0 {
				q.remove(w)
			}
		}
	}
}
func (o *description) notify(index uint16, mask uint64) {
	if watchCount == 0 || o.flags&pathOnly != 0 || o.kind != regular && o.kind != directory {
		return
	}
	if o.kind == directory {
		mask |= inDir
	}
	emit(o.inode, mask, 0, &emptyName)
	if int(index) >= len(openNames) {
		emit(o.parent, mask, 0, nil)
	} else if openNames[index].n != 0 {
		emit(o.parent, mask, 0, &openNames[index])
	}
}

// Snapshot names before the VFS borrows the page. Emit only after success.
// Renames move the open dentry, not other hardlinks to the same inode.
var oldLeaf, newLeaf leaf

func (p *page) change(op, a, b, c, d uint64) uint64 {
	if watchCount == 0 && op != 9 && op != 11 {
		return p.fs(op, a, b, c, d)
	}
	if c == 0 || c > 255 || op == 11 && (d == 0 || d > 255) {
		return invalid
	}
	buf := p.data()
	oldLeaf.set(buf, 0, c)
	if op == 11 {
		newLeaf.set(buf, c, d)
	}
	if watchCount == 0 {
		// Without active watches, only maintain names for a future directory watch.
		rc := p.fs(op, a, b, c, d)
		if int64(rc) >= 0 {
			for i := 1; i < len(openNames); i++ {
				o := &objects[i]
				l := &openNames[i]
				if o.refs == 0 {
					continue
				}
				if op == 11 && o.parent == b && l.same(&newLeaf) && !(a == b && l.same(&oldLeaf)) {
					l.n = 0
				}
				if o.parent == a && l.same(&oldLeaf) {
					if op == 11 {
						o.parent = b
						l.assign(&newLeaf)
					} else {
						l.n = 0
					}
				}
			}
		}
		return rc
	}
	var node, dest, links, mode uint64
	if op == 9 || op == 11 {
		node = p.lookup(a, c)
		if int64(node) < 0 {
			return node
		}
		links, mode = p[13], p[9]
		if op == 11 {
			for i := uint64(0); i < d; i++ {
				buf[i] = newLeaf.b[i]
			}
			dest = p.lookup(b, d)
			links = p[13]
			if int64(dest) < 0 && dest != noEntry {
				return dest
			}
			for i := uint64(0); i < d; i++ {
				buf[c+i] = newLeaf.b[i]
			}
		}
		for i := uint64(0); i < c; i++ {
			buf[i] = oldLeaf.b[i]
		}
	}
	rc := p.fs(op, a, b, c, d)
	if int64(rc) < 0 {
		return rc
	}
	var dir uint64
	if mode&0170000 == 0040000 || op == 7 && b&0170000 == 0040000 {
		dir = inDir
	}
	switch op {
	case 7, 10, 12:
		if op == 10 {
			emit(b, 4, 0, &emptyName)
		}
		emit(a, 0x100|dir, 0, &oldLeaf)
	case 9, 11:
		if node == dest {
			return rc
		}
		victim, parent, name := node, a, &oldLeaf
		if op == 11 {
			victim, parent, name = dest, b, &newLeaf
			moveCookie = uint64(uint32(moveCookie + 1))
			if moveCookie == 0 {
				moveCookie++
			}
			emit(a, 0x40|dir, moveCookie, &oldLeaf)
			emit(b, 0x80|dir, moveCookie, &newLeaf)
			emit(node, 0x800, 0, &emptyName)
		} else {
			emit(a, 0x200|dir, 0, &oldLeaf)
		}
		for i := 1; i < len(openNames); i++ {
			o := &objects[i]
			if o.refs == 0 {
				continue
			}
			l := &openNames[i]
			if o.inode == victim && o.parent == parent && l.same(name) {
				l.n = 0
			}
			if op == 11 && o.inode == node && o.parent == a && l.same(&oldLeaf) {
				o.parent = b
				l.assign(&newLeaf)
			}
		}
		if victim != noEntry {
			emit(victim, 4, 0, &emptyName)
			if links <= 1 || dir != 0 {
				finishUnlink(victim, true)
			}
		}
	}
	return rc
}

// Unlink removes a name, not the open description. An inode with no
// remaining links stays pinned by each live description until release.
// The final release is serialized with the next allocation of this inode.
func finishUnlink(node uint64, removed bool) {
	if watchCount == 0 {
		return
	}
	found := false
	for i := range notifications {
		q := &notifications[i]
		if !q.active {
			continue
		}
		for j := range q.watches {
			w := &q.watches[j]
			if w.id == 0 || w.node != node {
				continue
			}
			if removed && !w.delayed {
				w.delayed = true
				delayedWatches++
			}
			if w.delayed {
				found = true
			}
		}
	}
	if !found {
		return
	}
	for i := 1; i < len(objects); i++ {
		o := &objects[i]
		if o.refs != 0 && o.inode == node && (o.kind == regular || o.kind == directory) {
			return
		}
	}
	emit(node, 0x400, 0, &emptyName)
}
