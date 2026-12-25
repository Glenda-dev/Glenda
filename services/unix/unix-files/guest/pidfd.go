package guest

const pidKind = 9

// The PID allocator is monotonic. A slot is only a hint: once the task
// has been reaped, reuse of the same slot must not retarget the handle.
func (t *task) pidfd(p *page, pid, flags uint64) uint64 {
	if int32(pid) <= 0 || flags & ^uint64(nonblock) != 0 {
		return invalid
	}
	slot := call(p[0], 8, 17, pid, 0, 0, 0)
	if int64(slot) < 0 {
		return slot
	}
	fd := t.free(0)
	if fd == tooMany {
		return fd
	}
	if r := t.install(fd, pidKind, pid, flags|closeExec|2, p[21]); r != fd {
		return r
	}
	objects[t.files[fd].index].parent = slot
	return fd
}

func (o *description) pidReady(p *page, events uint64) uint64 {
	state := call(p[0], 8, 18, o.parent, 0, 0, 0)
	if int64(state) < 0 || p[8] != o.inode {
		return events&1 | 16
	}
	if state == 3 {
		return events & 1
	}
	return 0
}
