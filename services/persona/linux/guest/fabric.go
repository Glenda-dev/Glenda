//go:build glendaguest

package guest

// The signed control record grants one exact MAP_SHARED view to PID 1.
// The VFS pin carries the actual inode and verifies open-mode rights.
// A failed grant must never silently create ordinary RAM in its place.
func (p *page) fabricMap(t *task, fd, addr, n, prot, flags, offset uint64, moving bool) int64 {
	if p[21] != 1 || p.getpid(t) != 1 || moving || flags != 1 || offset != 0 || (prot != 1 && prot != 3) {
		return -13
	}
	if p.files(18, fd, 193, 0, 0) != 192 {
		return -13
	}
	return p.core(30, addr, n, prot, p[31])
}
