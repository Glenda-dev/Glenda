package guest

const (
	socketService = 13
	socketKind    = 6
)

func (p *page) socket(op, id, b, c, d uint64) uint64 {
	return call(p[0], socketService, op, id, b, c, d)
}
func (t *task) attachSocket(p *page, handle, flags uint64) uint64 {
	fd := t.free(0)
	if fd == tooMany {
		return tooMany
	}
	return t.install(fd, socketKind, handle, 2|(flags&(closeExec|nonblock)), p[21])
}

// socketPath resolves against the caller's current namespace. Pin a bound
// inode until final close, even after unlink. A second socket may then bind
// the old spelling without ever resolving to the old listener.
func (t *task) socketPath(p *page, o *description, n, create uint64) uint64 {
	if o.kind != socketKind || n == 0 || n > 108 || create > 1 {
		return invalid
	}
	if create == 0 {
		node, _ := p.walk(t.root, t.cwd, n, true, false, false, 0)
		if int64(node) < 0 {
			return node
		}
		if !p.allowed(2) {
			return ^uint64(12)
		}
		if p[9]&0170000 != 0140000 {
			return ^uint64(110)
		}
		if node == devLog {
			return 0
		}
		if isBound(node) {
			node &^= bound
		}
		return node
	}
	if o.socketNode != 0 {
		return invalid
	}
	if p.data()[n-1] == '/' {
		return notDir
	}
	dir, _ := p.walk(t.root, t.cwd, n, false, true, false, 0)
	if int64(dir) < 0 {
		return dir
	}
	if !p.allowed(3) {
		return ^uint64(12)
	}
	length := p[18]
	if length == 0 || length > 255 {
		return invalid
	}
	// Preserve the existing devfs endpoint. A pathname in a chroot where
	// /dev/log is a disk entry never reaches this branch.
	if dir == devRoot && p.data().matches(0, length, "log") {
		return 0
	}
	gid := p[29]
	if p[9]&02000 != 0 {
		gid = p[12]
	}
	p[11], p[12] = p[28], gid
	node := p.fs(7, dir, 0140000|0777&^p[30], length, 0)
	if node == exists {
		return ^uint64(97)
	}
	if int64(node) < 0 {
		return node
	}
	if rc := p.reference(21, node); int64(rc) < 0 {
		p.fs(9, dir, 0, length, 0)
		return rc
	}
	o.socketNode = node
	if isBound(node) {
		node &^= bound
	}
	return node
}
