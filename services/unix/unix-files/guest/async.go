package guest

const asyncFlag = 1 << 13

// Established Unix streams have one reciprocal endpoint. Index by the
// writer's slot, but match both generation-bearing socket identifiers.
// Dup and fork share this registration until final release.
type asyncReader struct {
	writer, reader, pid, uid, euid uint64
	enabled                        bool
}

var readers [64]asyncReader

func (o *description) asyncControl(p *page, cmd, value uint64) uint64 {
	if o.kind != socketKind {
		return ^uint64(94)
	}
	peer := p.socket(22, o.inode, 0, 0, 0)
	if int64(peer) < 0 {
		return ^uint64(94)
	}
	writer := uint64(uint32(peer))
	r := &readers[writer%64]
	if r.writer != writer || r.reader != o.inode {
		*r = asyncReader{writer: writer, reader: o.inode}
	}
	switch cmd {
	case 8: // F_SETOWN: self or clear. Never grant another process a signal target.
		pid := uint64(uint32(value))
		if pid != 0 && pid != p.pid() {
			return ^uint64(94)
		}
		r.pid, r.uid, r.euid = pid, p[26], p[28]
	case 9:
		return r.pid
	default:
		r.enabled = value != 0
		o.flags &^= asyncFlag
		if r.enabled {
			o.flags |= asyncFlag
		}
	}
	return 0
}

func (o *description) notifyReader(p *page) {
	r := &readers[o.inode%64]
	if r.writer == o.inode && r.enabled && r.pid != 0 {
		// A vanished or no longer permitted owner cannot undo the write.
		call(p[0], 8, 20, r.pid, r.uid, r.euid, 0)
	}
}

func (o *description) sendStream(p *page, count, flags uint64) uint64 {
	if o.kind != socketKind {
		return ^uint64(87)
	}
	n := p.socket(5, o.inode, count, 0, flags)
	if int64(n) > 0 {
		o.notifyReader(p)
	}
	return n
}

func (o *description) releaseAsync(p *page) {
	o.notifyReader(p)
	for i := range readers {
		r := &readers[i]
		if r.reader == o.inode || r.writer == o.inode {
			*r = asyncReader{}
		}
	}
}
