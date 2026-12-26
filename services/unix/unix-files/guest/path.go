package guest

// The dispatcher serializes namespace walks. Keep the suffix disjoint from
// the loan while traversing backend, tmpfs and virtual links in either direction.
var pending [4096]byte
var saved [4096]byte
var resolvedParent uint64

func (p *page) lookup(parent, size uint64) uint64 {
	if parent == 2 || parent >= devNull && parent < ramBase {
		if node := p.virtualLookup(parent, size); node != 0 {
			return node
		}
	}
	if parent == (bound|2) && p.data().matches(0, size, "..") {
		return linkMount.parent
	}
	node := p.fs(23, parent, 0, size, 0)
	if linkMount.target != 0 && node == linkMount.target {
		return bound | 2
	}
	return node
}

func (p *page) walk(root, dir, n uint64, follow, parent, creating bool, mode uint64) (uint64, bool) {
	walkedName.n = 0
	resolvedParent = 0
	b := p.data()
	pos := uint64(len(pending)) - n
	for i := uint64(0); i < n; i++ {
		if b[i] == 0 {
			return invalid, false
		}
		pending[pos+i] = b[i]
	}
	if b[0] == '/' {
		dir = root
	} else if err := p.below(dir, root); int64(err) < 0 {
		return err, false
	}
	links := 0
	refresh := true
	for {
		if refresh {
			if err := p.fs(4, dir, 0, 0, 0); int64(err) < 0 {
				return err, false
			}
			refresh = false
		}
		if p[9]&0170000 != 0040000 {
			return notDir, false
		}
		for pos < 4096 && pending[pos] == '/' {
			pos++
		}
		if pos == 4096 {
			if parent {
				return busy, false
			}
			return dir, false
		}
		if !p.allowed(1) {
			return ^uint64(12), false
		}
		start := pos
		for pos < 4096 && pending[pos] != '/' {
			if pos-start == 255 {
				return tooLong, false
			}
			b[pos-start] = pending[pos]
			pos++
		}
		length := pos - start
		dot := length == 1 && b[0] == '.'
		up := length == 2 && b[0] == '.' && b[1] == '.'
		if parent {
			end := pos
			for end < 4096 && pending[end] == '/' {
				end++
			}
			if end == 4096 {
				if dot || up {
					return invalid, false
				}
				if dir == 2 && p.virtualLookup(2, length) != 0 {
					return busy, false
				}
				if dir >= devNull && dir < ramBase && !(dir == devRoot && b.matches(0, length, "log")) {
					return readOnly, false
				}
				p[18] = length
				return dir, false
			}
		}
		if dot || (up && dir == root) {
			continue
		}
		canCreate := creating && p.allowed(3)
		createGID := p[29]
		if p[9]&02000 != 0 {
			createGID = p[12]
		}
		resolvedParent = dir
		if pos == 4096 {
			walkedName.set(b, 0, length)
		}
		p[8] = 0
		child := p.lookup(dir, length)
		if root != volumeRoot && isBound(child) {
			return crossDevice, false
		}
		if child == noEntry && creating && pos == 4096 {
			if !canCreate {
				return ^uint64(12), false
			}
			p[11], p[12] = p[28], createGID
			if p[28] != 0 && !p.inGroup(createGID) {
				mode &^= 02000
			}
			child = p.fs(7, dir, 0100000|mode&07777&^p[30], length, 0)
			if int64(child) < 0 {
				return child, false
			}
			emit(dir, 0x100, 0, &walkedName)
			if err := p.fs(4, child, 0, 0, 0); int64(err) < 0 {
				return err, false
			}
			return child, true
		}
		if int64(child) < 0 {
			return child, false
		}
		// Both disk and tmpfs return metadata with a successful lookup.
		// Virtual nodes and crossing a mount can require a separate stat.
		if p[8] != child || child >= devNull && child < ramBase {
			if err := p.fs(4, child, 0, 0, 0); int64(err) < 0 {
				return err, false
			}
		}
		if p[9]&0170000 != 0120000 || pos == 4096 && !follow {
			if pos == 4096 {
				return child, false
			}
			dir = child
			continue
		}
		if links == 40 {
			return loop, false
		}
		links++
		refresh = true
		size := p.fs(3, child, 0, 4096, 0)
		if int64(size) < 0 {
			return size, false
		}
		if size == 0 {
			return noEntry, false
		}
		if size >= pos {
			return tooLong, false
		}
		pos -= size
		for i := uint64(0); i < size; i++ {
			if b[i] == 0 {
				return ioError, false
			}
			pending[pos+i] = b[i]
		}
		if b[0] == '/' {
			dir = root
		}
	}
}

func (t *task) path(p *page, op, dfd, flags, n, mode, waiter uint64) uint64 {
	if n >= 4096 {
		return tooLong
	}
	if uint32(dfd) == 0xffffff9c {
		dfd = atCWD
	}
	if n == 0 {
		if op == 8 && flags&0x1000 != 0 {
			if dfd == atCWD {
				return p.mountToken(t.cwd, flags, p.fs(4, t.cwd, 0, 0, 0))
			}
			if dfd >= limit || t.files[dfd].index == 0 {
				return badFD
			}
			o := &objects[t.files[dfd].index]
			if flags&requireReachable != 0 && t.root != volumeRoot {
				if o.kind == directory {
					if err := p.below(o.inode, t.root); int64(err) < 0 {
						return err
					}
				} else if o.kind != regular || o.inode >= devNull || isBound(o.inode) || int64(p.fdPath(o, t.root)) < 0 {
					return deniedPath
				}
			}
			rc := o.stat(p)
			if flags&statMount == 0 || rc != 0 {
				return rc
			}
			if o.kind == pipe && o.pathNode != 0 {
				return p.mountToken(o.pathNode, flags, rc)
			}
			if o.kind == regular || o.kind == directory || o.kind == console || o.kind == other {
				return p.mountToken(o.inode, flags, rc)
			}
			// Anonymous descriptions have no entry in the mount namespace.
			return rc
		}
		if op == 9 && dfd < limit && t.files[dfd].index != 0 {
			o := &objects[t.files[dfd].index]
			if err := o.stat(p); int64(err) < 0 {
				return err
			}
			if p[9]&0170000 != 0120000 {
				return noEntry
			}
			return p.fs(3, o.inode, 0, flags, 0)
		}
		return noEntry
	}
	dir := t.cwd
	if p.data()[0] != '/' && dfd != atCWD {
		if dfd >= limit || t.files[dfd].index == 0 {
			return badFD
		}
		obj := &objects[t.files[dfd].index]
		if obj.kind != directory {
			return notDir
		}
		dir = obj.inode
	}
	dirFlag, noFollow := uint64(0x10000), uint64(0x20000)
	if p[1] == 183 {
		dirFlag, noFollow = 0x4000, 0x8000
	}
	fd := uint64(0)
	follow := op != 9 && (op != 8 || flags&0x100 == 0)
	if op == 1 {
		fd = t.free(0)
		if fd == tooMany {
			return tooMany
		}
		if flags&pathOnly != 0 {
			flags &= pathOnly | closeExec | dirFlag | noFollow
		}
		if flags&3 == 3 || flags&(create|dirFlag) == create|dirFlag {
			return invalid
		}
		follow = flags&noFollow == 0 && flags&(create|exclusive) != create|exclusive
	}
	node, created := p.walk(t.root, dir, n, follow, op == 23, op == 1 && flags&create != 0, mode)
	if int64(node) < 0 {
		return node
	}
	format := p[9] & 0170000
	switch op {
	case 23:
		return node
	case 8:
		return p.mountToken(node, flags, 0)
	case 9:
		if format != 0120000 || flags == 0 {
			return invalid
		}
		if flags > p[3] {
			flags = p[3]
		}
		return p.fs(3, node, 0, flags, 0)
	case 12, 29:
		if format != 0040000 {
			return notDir
		}
		if !p.allowed(1) {
			return ^uint64(12)
		}
		if op == 29 {
			if node >= devNull || isBound(node) {
				return crossDevice
			}
			return t.setRoot(p, node)
		}
		return t.move(p, node)
	}
	if !created && flags&(create|exclusive) == create|exclusive {
		return exists
	}
	if format == 0120000 && flags&pathOnly == 0 {
		return loop
	}
	if format != 0040000 && flags&dirFlag != 0 {
		return notDir
	}
	if !created && flags&pathOnly == 0 {
		want := uint64(0)
		if flags&3 != 1 {
			want |= 4
		}
		if flags&3 != 0 || flags&truncate != 0 {
			want |= 2
		}
		if !p.allowed(want) {
			return ^uint64(12)
		}
	}
	kind := uint64(other)
	switch format {
	case 0040000:
		if flags&(3|truncate) != 0 {
			return isDir
		}
		kind = directory
	case 0100000:
		if flags&(3|truncate) != 0 && p.volumeFlags(node)&1 != 0 {
			return readOnly
		}
		kind = regular
		if node >= devNull && node < ramBase {
			if flags&(3|truncate) != 0 && !virtualWritable(node) {
				return readOnly
			}
		} else if flags&truncate != 0 {
			if err := p.fs(8, node, 0, 0, 0); int64(err) < 0 {
				return err
			}
		}
	case 0010000:
		if flags&pathOnly == 0 {
			return t.openFIFO(p, waiter, fd, node, flags)
		}
	case 0140000:
		if flags&pathOnly == 0 {
			return ^uint64(5)
		}
	case 0020000, 0060000:
		if flags&pathOnly == 0 {
			if p.volumeFlags(node)&4 != 0 {
				return ^uint64(12)
			}
			return t.openDevice(p, fd, node, flags)
		}
	}
	if rc := p.reference(21, node); int64(rc) < 0 {
		return rc
	}
	// A proc file is bound to the PID at open. Slots may be reused once
	// wait consumes an exit, even while another task holds the file open.
	owner := p[21]
	if kind == regular && node >= devNull && node < ramBase && ownerSlot(node) != 0 {
		slot := ownerSlot(node)
		owner = p.pid()
		if slot != p[21] {
			if int64(p.process(slot)) <= 0 {
				return noEntry
			}
			owner = p[8]
		}
	}
	result := t.install(fd, kind, node, flags, owner)
	if result == fd {
		idx := t.files[fd].index
		o := &objects[idx]
		o.parent = resolvedParent
		if int(idx) < len(openNames) {
			openNames[idx].assign(&walkedName)
		}
		if flags&truncate != 0 && kind == regular && !created {
			o.notify(idx, 2)
		}
		o.notify(idx, 32)
	}
	return result
}

func (t *task) getcwd(p *page, capacity uint64) uint64 {
	return p.directoryPath(t.cwd, t.root, capacity)
}
func (p *page) directoryPath(cur, root, capacity uint64) uint64 {
	pos := uint64(len(saved) - 1)
	saved[pos] = 0
	if cur == root {
		pos--
		saved[pos] = '/'
	}
	for cur != root {
		if root != volumeRoot && (cur <= volumeRoot || cur >= devNull || isBound(cur)) {
			return noEntry
		}
		if cur == (bound | 2) {
			if linkMount.length > pos {
				return tooLong
			}
			pos -= linkMount.length
			for j := uint64(0); j < linkMount.length; j++ {
				saved[pos+j] = linkMount.path[j]
			}
			break
		}
		if cur == procRoot || cur == devRoot || cur == sysRoot || cur == runRoot || cur == shmRoot || cur == tmpRoot || cur == lockRoot {
			for j := uint64(1); j < mountCount; j++ {
				path, _, _, node := mountPoint(j)
				if node != cur {
					continue
				}
				if int(pos) < len(path) {
					return tooLong
				}
				pos -= uint64(len(path))
				for i := 0; i < len(path); i++ {
					saved[pos+uint64(i)] = path[i]
				}
				break
			}
			break
		}
		buf := p.data()
		buf[0], buf[1] = '.', '.'
		parent := p.lookup(cur, 2)
		if int64(parent) < 0 {
			return parent
		}
		if parent == cur {
			return loop
		}
		cookie := uint64(0)
		for {
			n := p.fs(5, parent, cookie, 0, 0)
			if int64(n) < 0 {
				return n
			}
			if n == 0 {
				return noEntry
			}
			if n > 255 || p[7] <= cookie {
				return ioError
			}
			cookie = p[7]
			match := p[8] == cur || isBound(cur) && p[8] == cur&^bound
			if parent == 2 && cur >= devNull {
				match = p.virtualLookup(2, n) == cur
			}
			if match {
				if n >= pos {
					return tooLong
				}
				pos -= n
				for j := uint64(0); j < n; j++ {
					saved[pos+j] = buf[j]
				}
				pos--
				saved[pos] = '/'
				break
			}
		}
		cur = parent
	}
	n := uint64(len(saved)) - pos
	if n > capacity {
		return tooSmall
	}
	for i := uint64(0); i < n; i++ {
		p.data()[i] = saved[pos+i]
	}
	return n
}

func (p *page) allowed(want uint64) bool {
	if p[28] == 0 {
		return true
	}
	mode := p[9]
	if p[28] == p[11] {
		mode >>= 6
	} else if p.inGroup(p[12]) {
		mode >>= 3
	}
	return mode&want == want
}

func (p *page) inGroup(gid uint64) bool {
	if p[29] == gid {
		return true
	}
	for j := uint64(0); j < p[160] && j < 64; j++ {
		if p[161+j] == gid {
			return true
		}
	}
	return false
}
