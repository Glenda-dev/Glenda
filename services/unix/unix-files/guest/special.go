package guest

func (p *page) pid() uint64 {
	if p[22] != 0 {
		return p[22]
	}
	return p[21]
}
func (b *buffer) text(pos uint64, s string) uint64 {
	for i := 0; i < len(s); i++ {
		b[pos] = s[i]
		pos++
	}
	return pos
}
func (b *buffer) decimal(pos, value uint64) uint64 {
	start := pos
	for {
		b[pos] = '0' + byte(value%10)
		pos++
		value /= 10
		if value == 0 {
			break
		}
	}
	for i, j := start, pos-1; i < j; i, j = i+1, j-1 {
		b[i], b[j] = b[j], b[i]
	}
	return pos
}
func (b *buffer) matches(start, end uint64, s string) bool {
	if end-start != uint64(len(s)) {
		return false
	}
	for i := 0; i < len(s); i++ {
		if b[start+uint64(i)] != s[i] {
			return false
		}
	}
	return true
}

func baseNode(id uint64) uint64  { return id & 0x10000ffff }
func ownerSlot(id uint64) uint64 { return (id >> 16) & 255 }
func number(id uint64) uint64    { return (id >> 24) & 255 }
func (p *page) process(slot uint64) uint64 {
	state := call(p[0], 8, 18, slot, 0, 0, 0)
	if int64(state) > 0 {
		return state
	}
	if slot == p[21] {
		p[8], p[9], p[10], p[11] = p.pid(), p[23], p[24], p[25]
		p[12], p[13], p[14], p[15], p[16] = p[26], p[27], p[28], p[29], 0
		p[17] = 0
		return 1
	}
	return state
}

// The process service owns the address-space policy. Recheck it when
// following an existing proc link or using an already open directory.
// The resident profile has one privileged UID and no ptrace interface.
func (p *page) mayInspect(slot uint64) bool {
	if slot == 0 || slot >= uint64(len(tasks)) {
		return false
	}
	if slot == p[21] || p[28] == 0 {
		return true
	}
	return int64(p.process(slot)) > 0 && uint32(p[17])&^uint32(2) == 0 &&
		p[28] == p[12] && p[28] == p[14] && p[29] == p[13] && p[29] == p[15]
}

func (p *page) virtualLookup(dir, n uint64) uint64 {
	b := p.data()
	base, slot := baseNode(dir), ownerSlot(dir)
	if dir == 2 {
		base = 2
		if b.matches(0, n, "tmp") && p.mounted(7) {
			return tmpRoot
		}
		if b.matches(0, n, "run") && p.mounted(5) {
			return runRoot
		}
	} else if dir == devRoot && b.matches(0, n, "shm") && p.mounted(6) {
		return shmRoot
	}
	if n == 2 && b[0] == '.' && b[1] == '.' {
		if base == procTask {
			return procRoot
		}
		parent, _, _, _ := spec(base)
		if parent == procTask {
			parent |= slot << 16
		}
		return parent
	}
	for id := devNull; id < procTask; id++ {
		parent, name, _, _ := spec(id)
		if parent == base && b.matches(0, n, name) {
			if id == procTaskSmaps && slot != p[21] {
				return ^uint64(12)
			}
			switch id {
			case procTaskEnv, procTaskFD, procTaskExe, procTaskCwd:
				if !p.mayInspect(slot) {
					return ^uint64(12)
				}
			}
			if id == devRoot && !p.mounted(3) || id == procRoot && !p.mounted(1) || id == sysRoot && !p.mounted(2) {
				return 0
			}
			if id == devLog {
				return p.syslogEndpoint(0)
			}
			return id | slot<<16
		}
	}
	if dir == 2 {
		return 0
	}
	if n > 10 {
		return noEntry
	}
	value := uint64(0)
	for i := uint64(0); i < n; i++ {
		if b[i] < '0' || b[i] > '9' {
			return noEntry
		}
		value = value*10 + uint64(b[i]-'0')
	}
	switch base {
	case procRoot:
		if value == p.pid() {
			return procTask | p[21]<<16
		}
		s := call(p[0], 8, 17, value, 0, 0, 0)
		if s >= 1 && s <= 64 {
			return procTask | s<<16
		}
	case procTaskFD:
		if !p.mayInspect(slot) {
			return ^uint64(12)
		}
		if slot > 0 && slot <= 64 && value < limit && tasks[slot].files[value].index != 0 {
			return procFDLink | slot<<16 | value<<24
		}
	case devPts:
		if !p.mounted(4) {
			return noEntry
		}
		if value < 16 && call(p[0], 10, 13, value, 0, 0, 0) == 1 {
			return ptsSlave | value<<24
		}
	}
	return noEntry
}

func (p *page) synthetic(node uint64) {
	base, slot := baseNode(node), ownerSlot(node)
	uid, gid := uint64(0), uint64(0)
	if slot != 0 && int64(p.process(slot)) > 0 {
		uid, gid = p[14], p[15]
	}
	for i := 8; i <= 18; i++ {
		p[i] = 0
	}
	_, _, mode, dev := spec(base)
	switch base {
	case procTask:
		mode = 0040555
	case procFDLink:
		mode = 0120700
	case ptsMaster:
		mode, dev = 0020666, 0x502
	case ptsSlave:
		mode, dev = 0020620, 0x8800+number(node)
	}
	if m := deviceMeta(node); m != nil && m.mode != 0 {
		mode, uid, gid = m.mode, m.uid, m.gid
	}
	if mode&0170000 == 0120000 {
		p[10] = 64
	}
	p[8], p[9], p[11], p[12], p[13], p[18] = node, mode, uid, gid, 1, dev
	if mode&0170000 == 0040000 {
		p[13] = 2
	}
}

func (p *page) virtualEntry(dir, cookie uint64) uint64 {
	b := p.data()
	base, slot := baseNode(dir), ownerSlot(dir)
	if base == procTaskFD && !p.mayInspect(slot) {
		return ^uint64(12)
	}
	if cookie < 2 {
		p[7], p[8], p[9] = cookie+1, dir, 0040555
		if cookie == 0 {
			return b.text(0, ".")
		}
		b.text(0, "..")
		p[8] = p.virtualLookup(dir, 2)
		return 2
	}
	const fixed = procTask - devNull + 2
	for i := cookie; i < fixed; i++ {
		node := devNull + i - 2
		parent, name, _, _ := spec(node)
		if parent != base {
			continue
		}
		if node == devLog && p.syslogEndpoint(0) != devLog {
			continue
		}
		p.synthetic(node | slot<<16)
		p[7] = i + 1
		return b.text(0, name)
	}
	if cookie < fixed {
		cookie = fixed
	}
	for i := cookie - fixed; i < limit; i++ {
		var id, num uint64
		switch base {
		case devRoot:
			if i != 0 || !p.mounted(6) {
				return 0
			}
			p[8], p[9], p[7] = shmRoot, 0041777, fixed+1
			return b.text(0, "shm")
		case procRoot:
			if i >= 64 {
				return 0
			}
			if int64(p.process(i+1)) <= 0 {
				continue
			}
			id, num = procTask|(i+1)<<16, p[8]
		case procTaskFD:
			if tasks[slot].files[i].index == 0 {
				continue
			}
			id, num = procFDLink|slot<<16|i<<24, i
		case devPts:
			if i >= 16 || !p.mounted(4) {
				return 0
			}
			if call(p[0], 10, 13, i, 0, 0, 0) != 1 {
				continue
			}
			id, num = ptsSlave|i<<24, i
		default:
			return 0
		}
		p.synthetic(id)
		p[7] = fixed + i + 1
		return b.decimal(0, num)
	}
	return 0
}

func (p *page) virtualLink(node, max uint64) uint64 {
	b := p.data()
	slot := ownerSlot(node)
	switch baseNode(node) {
	case procTaskExe, procTaskCwd, procFDLink:
		if !p.mayInspect(slot) {
			return ^uint64(12)
		}
	}
	t := &tasks[slot]
	var n uint64
	switch baseNode(node) {
	case procSelf:
		n = b.decimal(0, p.pid())
	case procTaskExe:
		n = t.exeLen
		for i := uint64(0); i < n; i++ {
			b[i] = t.exe[i]
		}
	case procTaskCwd:
		n = t.getcwd(p, 4096)
		if int64(n) < 0 {
			return n
		}
		n--
	case procMounts:
		n = b.text(0, "self/mounts")
	case devFD:
		n = b.text(0, "/proc/self/fd")
	case devIn, devOut, devErr:
		n = b.decimal(b.text(0, "/proc/self/fd/"), node-devIn)
	case procFDLink:
		index := t.files[number(node)].index
		if index == 0 {
			return noEntry
		}
		o := &objects[index]
		if o.kind == pipe || o.kind == socketKind {
			if o.kind == pipe {
				n = b.text(0, "pipe:[")
			} else {
				n = b.text(0, "socket:[")
			}
			n = b.text(b.decimal(n, o.inode), "]")
		} else if o.pty() {
			if o.side() == 0 {
				n = b.text(0, "/dev/ptmx")
			} else {
				n = b.decimal(b.text(0, "/dev/pts/"), number(o.inode))
			}
		} else if o.inode >= devNull && o.inode < ramBase {
			_, name, _, _ := spec(baseNode(o.inode))
			n = b.text(b.text(0, "/dev/"), name)
		} else {
			n = p.fdPath(o, t.root)
			if int64(n) < 0 {
				return n
			}
		}
	default:
		return invalid
	}
	if n == 0 {
		return noEntry
	}
	if n > max {
		return max
	}
	return n
}

func virtualWritable(node uint64) bool {
	return node == procHost || node == procDomain || node == procHotplug
}

func (p *page) fdPath(o *description, root uint64) uint64 {
	if o.kind == directory {
		n := p.directoryPath(o.inode, root, 4096)
		if int64(n) < 0 {
			return n
		}
		return n - 1
	}
	parent := o.parent
	if o.inode >= ramBase {
		if node := p.ram().node(o.inode); node != nil {
			parent = node.parent
		}
	}
	if parent == 0 {
		return noEntry
	}
	n := p.directoryPath(parent, root, 4096)
	if int64(n) < 0 {
		return n
	}
	n--
	start := 4095 - n
	cookie := uint64(0)
	for {
		m := p.fs(5, parent, cookie, 0, 0)
		if int64(m) < 0 {
			return m
		}
		if m == 0 {
			return noEntry
		}
		if p[7] <= cookie {
			return ioError
		}
		cookie = p[7]
		if p[8] != o.inode {
			continue
		}
		b := p.data()
		prefix := n
		if n != 1 {
			prefix++
		}
		if prefix+m >= 4096 {
			return tooLong
		}
		for j := m; j > 0; j-- {
			b[prefix+j-1] = b[j-1]
		}
		for j := uint64(0); j < n; j++ {
			b[j] = saved[start+j]
		}
		if n != 1 {
			b[n] = '/'
		}
		return prefix + m
	}
}
