package guest

// One slot per open description, not per descriptor. A picked context
// pins the live root. A fresh tmpfs has no namespace entry until attachment.
const (
	contextKind = 13
	treeKind    = 14
	configuring = 1
	created     = 2
	picked      = 3
	finished    = 4
	detached    = 5
)

type mountContext struct {
	phase, flags, mode, pages uint64
	source, sized, changeRO   bool
}

var ptsMode = uint64(0020620)

var mountContexts [32]mountContext

func (t *task) newContext(p *page, node, clo uint64, s mountContext) uint64 {
	fd := t.free(0)
	if fd == tooMany {
		return fd
	}
	for i := range mountContexts {
		if mountContexts[i].phase != 0 {
			continue
		}
		kind, flags := uint64(contextKind), clo*closeExec
		if s.phase == detached {
			kind = treeKind
			flags |= pathOnly
		} else {
			flags |= 2 // fscontext is an O_RDWR anonymous inode
		}
		if node != 0 {
			if rc := p.reference(21, node); int64(rc) < 0 {
				return rc
			}
		}
		rc := t.install(fd, kind, node, flags, 0)
		if int64(rc) < 0 {
			if node != 0 {
				p.reference(22, node)
			}
			return rc
		}
		objects[t.files[fd].index].parent = uint64(i)
		mountContexts[i] = s
		return fd
	}
	return tableFull
}

func (t *task) mountAPI(p *page, op, fd, arg, value uint64) uint64 {
	b := p.data()
	if op == 430 {
		if arg > 1 || fd >= 4096 {
			return invalid
		}
		if !b.matches(0, fd, "tmpfs") {
			return ^uint64(18)
		}
		if p.ram() == nil {
			return noSpace
		}
		return t.newContext(p, 0, arg, mountContext{phase: configuring, mode: 01777})
	}
	if op == 431 && int32(fd) < 0 {
		return invalid
	}
	if op == 432 && (arg > 1 || value&^15 != 0) {
		return invalid
	}
	if fd >= limit || t.files[fd].index == 0 {
		return badFD
	}
	o := &objects[t.files[fd].index]
	switch op {
	case 431, 432:
		if o.kind != contextKind {
			return invalid
		}
		s := &mountContexts[o.parent]
		if op == 431 {
			return s.configure(p, o.inode, arg, value)
		}
		if s.phase == configuring {
			return invalid
		}
		if s.phase != created {
			return busy
		}
		tree := *s
		tree.phase = detached
		tree.flags |= value
		rc := t.newContext(p, 0, arg, tree)
		if int64(rc) >= 0 {
			s.phase = finished
		}
		return rc
	case 429:
		if o.kind != treeKind || arg == 0 || arg >= 4096 {
			return invalid
		}
		s := &mountContexts[o.parent]
		for i := uint64(7); i < mountCount; i++ {
			path, _, _, node := mountPoint(i)
			if node < ramBase || node > tmpRoot || !b.matches(0, arg, path) {
				continue
			}
			b.text(arg, "tmpfs")
			if rc := p.mount(40, arg, 5, s.flags); rc != 0 {
				return rc
			}
			r := p.ram()
			root := r.node(node)
			root.mode = 0040000 | s.mode
			r.mountMode[node-ramBase] = uint16(s.mode)
			root.refs++
			r.quota[node-ramBase] = s.pages
			// Transfer the hold into an ordinary O_PATH description for every alias.
			o.kind, o.inode, o.parent = directory, node, 0
			*s = mountContext{}
			return 0
		}
		return ^uint64(94)
	case 433, 442:
		if op == 442 {
			// libmount clears NOSYMFOLLOW on remount. This namespace always follows symlinks.
			if arg&value != 0 || arg&^15 != 0 || value&^uint64(15|0x200000) != 0 {
				return invalid
			}
			if o.kind == treeKind {
				s := &mountContexts[o.parent]
				if s.flags&1 != 0 && s.changeRO && value&1 != 0 {
					return readOnly
				}
				s.flags = s.flags&^value | arg
				return 0
			}
		}
		if o.kind != directory || isBound(o.inode) {
			return invalid
		}
		i := p.volumeIndex(o.inode)
		_, _, _, root := mountPoint(i)
		if root != o.inode || !p.mounted(i) {
			return invalid
		}
		if op == 433 {
			if arg > 1 {
				return invalid
			}
			return t.newContext(p, root, arg, mountContext{phase: picked})
		}
		mountFlags[i] = mountFlags[i]&^value | arg
		return 0
	}
	return invalid
}

func (s *mountContext) configure(p *page, node, cmd, lengths uint64) uint64 {
	if s.phase != configuring && s.phase != picked {
		return busy
	}
	if cmd == 6 || cmd == 7 {
		if lengths != 0 {
			return invalid
		}
		if cmd == 6 {
			if s.phase != configuring {
				return busy
			}
			s.phase = created
			return 0
		}
		if s.phase != picked {
			return busy
		}
		i := p.volumeIndex(node)
		if s.sized {
			if node < ramBase || node > tmpRoot {
				return invalid
			}
			r := p.ram()
			if s.pages != 0 && r.usedPages(node) > s.pages {
				return invalid
			}
			r.quota[node-ramBase] = s.pages
		}

		if node == devPts && s.mode != 0 {
			ptsMode = s.mode
		}
		if s.changeRO {
			mountFlags[i] = mountFlags[i]&^1 | s.flags&1
		}
		*s = mountContext{phase: picked} // fspick contexts support another reconfiguration.
		return 0
	}
	k, v := (lengths>>16)&65535, lengths&65535
	if k == 0 || k > 255 || v >= 4096 {
		return invalid
	}
	b := p.data()
	if cmd == 0 && v == 0 && (b.matches(0, k, "rw") || b.matches(0, k, "ro")) {
		s.changeRO = true
		s.flags = 0
		if b[1] == 'o' {
			s.flags = 1
		}
		return 0
	}
	if cmd != 1 {
		return invalid
	}
	if b.matches(v, v+k, "source") {
		if node != 0 || s.source || !b.matches(0, v, "tmpfs") {
			return invalid
		}
		s.source = true
		return 0
	}
	mode := b.matches(v, v+k, "mode")
	if node == devPts {
		if mode && (b.matches(0, v, "600") || b.matches(0, v, "0600")) {
			s.mode = 0020600
			return 0
		}
		if mode && (b.matches(0, v, "620") || b.matches(0, v, "0620")) {
			s.mode = 0020620
			return 0
		}
		if b.matches(v, v+k, "gid") && b.matches(0, v, "5") {
			return 0
		}
		return invalid
	}
	if node != 0 && (node < ramBase || node > tmpRoot) || !mode && !b.matches(v, v+k, "size") {
		return invalid
	}
	base, scale := uint64(10), uint64(1)
	if mode {
		base = 8
	} else if v != 0 {
		switch b[v-1] {
		case 'k', 'K':
			scale = 1024
			v--
		case 'm', 'M':
			scale = 1 << 20
			v--
		case '%':
			scale = 0
			v--
		}
	}
	if v == 0 || v > 12 {
		return invalid
	}
	var n uint64
	for j := uint64(0); j < v; j++ {
		d := uint64(b[j] - '0')
		if d >= base {
			return invalid
		}
		n = n*base + d
	}
	if mode {
		if n > 07777 {
			return invalid
		}
		// Linux shmem_reconfigure preserves the permissions of an existing root.
		if s.phase == configuring {
			s.mode = n
		}
	} else {
		if scale == 0 {
			if n > 100 {
				return invalid
			}
			totalPages := lengths >> 32
			if totalPages == 0 {
				return invalid
			}
			n = totalPages * 4096 * n / 100
		} else {
			n *= scale
		}
		s.pages, s.sized = (n+4095)/4096, true
	}
	return 0
}

// The shared grant remains the outer bound even when a mount requests more.
func (r *ramFS) usedPages(root uint64) uint64 {
	var used uint64
	for j := range r.nodes {
		n := &r.nodes[j]
		if n.volumeID == root && n.first != 0 {
			used += (n.size + 4095) / 4096
		}
	}
	return used
}

func (r *ramFS) exceeds(root, extra uint64) bool {
	if root < ramBase || root > tmpRoot {
		return false
	}
	q := r.quota[root-ramBase]
	return q != 0 && q < uint64(len(r.data)) && r.usedPages(root)+extra > q
}

func (r *ramFS) limitStat(p *page, root uint64) {
	if root < ramBase || root > tmpRoot {
		return
	}
	q := r.quota[root-ramBase]
	if q == 0 || q >= p[10] {
		return
	}
	p[10] = q
	free := q - r.usedPages(root)
	if free < p[11] {
		p[11] = free
	}
}
