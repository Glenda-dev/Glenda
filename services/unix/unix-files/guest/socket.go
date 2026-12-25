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
