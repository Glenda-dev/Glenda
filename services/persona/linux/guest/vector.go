//go:build glendaguest

package guest

const (
	rwfSync        = 2 | 4
	rwfAppend      = 0x10
	rwfNoAppend    = 0x20
	rwfPositioning = rwfAppend | rwfNoAppend
)

func (p *page) readwrite(op, fd, buf, count, off uint64) int64 {
	return p.bufferIO(op, fd, buf, count, off, 0)
}
func (p *page) bufferIO(op, fd, buf, count, off, flags uint64) int64 {
	if count > p[3] {
		count = p[3]
	}
	write := op == 4 || op == 19
	if write && count != 0 && p.copyin(buf, 0, count) < 0 {
		return -14
	}
	n := p.dispatchIO(op, fd, count, off, flags)
	if !write && n > 0 && p.copyout(buf, 0, uint64(n)) < 0 {
		return -14
	}
	return n
}

func (p *page) dispatchIO(op, fd, count, off, flags uint64) int64 {
	n := p.files(op, fd, count, off, flags&rwfPositioning)
	if n == -11 && (op == 3 || op == 4) {
		tasks[p[21]].ioCount = count
	}
	if n > 0 && flags&rwfSync != 0 {
		if rc := p.core(19, 0, 0, 0, 0); rc < 0 {
			return rc
		}
	}
	return n
}

// Both LP64 targets pass the entire offset in argument four. The fifth
// argument carries no additional bits, and the sixth carries the v2 flags.
func (p *page) vector(n, fd, vec, count, off, flags uint64) int64 {
	if count > 1024 {
		return -22
	}
	write := n == 66 || n == 70 || n == 287
	explicit := n != 65 && n != 66
	if n == 286 || n == 287 {
		flags = uint64(uint32(flags))
		if flags & ^uint64(rwfSync|rwfPositioning) != 0 || !write && flags != 0 {
			return -95
		}
		if flags&rwfPositioning == rwfPositioning {
			return -22
		}
		explicit = off != ^uint64(0)
	} else {
		flags = 0
	}
	op := uint64(3)
	if explicit {
		if int64(off) < 0 {
			return -22
		}
		op = 18
	} else {
		off = 0
	}
	if write {
		op++
	}
	if count == 0 {
		return p.dispatchIO(op, fd, 0, off, flags)
	}
	if p.copyin(vec, 0, count*16) < 0 {
		return -14
	}
	if count == 1 {
		length := p.word(8)
		if int64(length) < 0 {
			return -22
		}
		return p.bufferIO(op, fd, p.word(0), length, off, flags)
	}
	return p.gatherIO(op, fd, count, off, flags, write)
}

// Copy the entire descriptor snapshot before reusing the loan. One provider
// operation preserves atomic append, pipe records and shared-position updates.
// A transfer larger than the loan may return a short count.
func (p *page) gatherIO(op, fd, count, off, flags uint64, write bool) int64 {
	var vectors [1024][2]uint64
	var total uint64
	for i := uint64(0); i < count; i++ {
		ptr, length := p.word(i*16), p.word(i*16+8)
		if int64(length) < 0 {
			return -22
		}
		if length > p[3]-total {
			length = p[3] - total
		}
		vectors[i][0], vectors[i][1] = ptr, length
		total += length
	}
	if write {
		var pos uint64
		for i := uint64(0); i < count; i++ {
			length := vectors[i][1]
			if length != 0 && p.copyin(vectors[i][0], pos, length) < 0 {
				return -14
			}
			pos += length
		}
	}
	n := p.dispatchIO(op, fd, total, off, flags)
	if write || n <= 0 {
		return n
	}
	var pos uint64
	for i := uint64(0); i < count && pos < uint64(n); i++ {
		length := vectors[i][1]
		if length > uint64(n)-pos {
			length = uint64(n) - pos
		}
		if length != 0 && p.copyout(vectors[i][0], pos, length) < 0 {
			if pos != 0 {
				return int64(pos)
			}
			return -14
		}
		pos += length
	}
	return n
}
