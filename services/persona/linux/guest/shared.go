//go:build glendaguest

package guest

// The leader owns the mapping list. Each mmap pins its inode once, even
// across split ranges and fork. A thread borrows its leader's list.
type fileView struct {
	owner, start, end, off, hold uint64
	dirty                        bool
}
type fileHold struct {
	inode, refs uint64
	writable    bool
}

var liveViews uint64
var views [512]fileView
var holds [513]fileHold
var viewCount [65]uint64

const userLimit = 1 << 38

func freeViews() int {
	n := 0
	for i := range views {
		if views[i].owner == 0 {
			n++
		}
	}
	return n
}
func addView(v fileView) {
	for i := range views {
		if views[i].owner == 0 {
			holds[v.hold].refs++
			views[i] = v
			viewCount[v.owner]++
			liveViews++
			return
		}
	}
}
func (p *page) putHold(h uint64) int64 {
	if h == 0 {
		return 0
	}
	item := &holds[h]
	item.refs--
	if item.refs != 0 {
		return 0
	}
	ino := item.inode
	*item = fileHold{}
	return p.files(43, ino, 0, 0, 0)
}
func (p *page) pinFile(fd, write uint64) int64 {
	for h := 1; h < len(holds); h++ {
		if holds[h].refs != 0 {
			continue
		}
		ino := p.files(41, fd, write, 0, 0)
		if ino < 0 {
			return ino
		}
		holds[h] = fileHold{uint64(ino), 1, p[8] != 0}
		return int64(h)
	}
	return -12
}
func copyViews(owner, child uint64) {
	inheritShm(owner, child)
	if viewCount[owner] == 0 {
		return
	}
	for i := range views {
		v := views[i]
		if v.owner == owner {
			v.owner = child
			addView(v)
		}
	}
}

func (p *page) syncViews(owner, start, end uint64) int64 {
	return p.syncFile(owner, start, end, 0)
}
func (p *page) syncFile(owner, start, end, inode uint64) int64 {
	return p.writeViews(owner, start, end, inode, 0, 1<<63)
}

// The backend completes all writeback synchronously. WAIT_BEFORE and
// WAIT_AFTER have no outstanding requests to drain. WRITE first publishes
// overlapping dirty mapping pages, then commits a full volume checkpoint
// because the journal cannot commit an isolated file extent.
func (p *page) syncRange(owner, fd, offset, length, flags uint64) int64 {
	fd, flags = uint64(uint32(fd)), uint64(uint32(flags))
	mode := p.files(11, fd, 3, 0, 0)
	if mode < 0 || mode&0x200000 != 0 {
		return -9
	}
	if flags&^7 != 0 || offset >= 1<<63 || length > 1<<63-1-offset {
		return -22
	}
	if r := p.files(7, fd, 0, 0, 0); r < 0 {
		return r
	}
	switch p[9] & 0170000 {
	case 0100000, 0040000, 0060000, 0120000:
	default:
		return -29
	}
	if flags&2 == 0 {
		return 0
	}
	end := uint64(1 << 63)
	if length != 0 {
		end = round(offset + length)
	}
	ino := p[8]
	if r := p.writeViews(owner, 0, userLimit, ino, offset&^4095, end); r < 0 {
		return r
	}
	// Volatile mounts do not own persistent blocks.
	if ino >= 1<<32 {
		return 0
	}
	return p.core(19, 0, 0, 0, 0)
}

func (p *page) writeViews(owner, start, end, inode, fileStart, fileEnd uint64) int64 {
	if viewCount[owner] == 0 {
		return 0
	}
	for i := range views {
		v := &views[i]
		if v.owner != owner || !v.dirty || inode != 0 && holds[v.hold].inode != inode || v.end <= start || v.start >= end {
			continue
		}
		lo, hi := max(v.off, fileStart), min(v.off+(v.end-v.start), fileEnd)
		if lo >= hi {
			continue
		}
		pos, stop := max(v.start+(lo-v.off), start), min(v.start+(hi-v.off), end)
		for pos < stop {
			n := min(stop-pos, p[3])
			// Checked kernel writeback also works after PROT_NONE.
			run := p.core(5, pos, 0, n, 1)
			if run < 0 {
				return run
			}
			if run == 0 {
				pos += n
				continue
			}
			pos += uint64(run) >> 32
			n = uint64(uint32(run))
			r := p.files(46, holds[v.hold].inode, v.off+(pos-v.start), n, 1)
			if r < 0 {
				return r
			}
			if rc := p.core(23, pos, n, 1, 0); rc < 0 {
				return rc
			}
			if uint64(r) < n {
				break
			}
			pos += n
		}
	}
	return 0
}

// Reserve space for the single extra record a middle cut may require.
// Do this and the writeback before modifying either the PTEs or the list.
func (p *page) beforeCut(owner, start, end uint64, need int) int64 {
	if rc := memoryLocks[owner].edit(start, end, false, false, 0); rc < 0 {
		return rc
	}
	if rc := checkShm(owner, start, end, false); rc < 0 {
		return rc
	}
	if viewCount[owner] != 0 {
		for i := range views {
			v := &views[i]
			if v.owner == owner && v.start < start && end < v.end {
				need++
				break
			}
		}
	}
	if need != 0 && freeViews() < need {
		return -12
	}
	return p.syncViews(owner, start, end)
}
func (p *page) cutViews(owner, start, end uint64) int64 {
	if rc := p.forgetLocks(owner, start, end); rc < 0 {
		return rc
	}
	p.cutRings(owner, start, end)
	if rc := p.cutShm(owner, start, end); rc < 0 {
		return rc
	}
	if viewCount[owner] == 0 {
		return 0
	}
	var err int64
	for i := range views {
		v := &views[i]
		if v.owner != owner || v.end <= start || v.start >= end {
			continue
		}
		if v.end > end {
			tail := *v
			tail.start = end
			tail.off += end - v.start
			if v.start >= start {
				*v = tail
				continue
			}
			addView(tail)
		}
		if v.start < start {
			v.end = start
			continue
		}
		if r := p.putHold(v.hold); r < 0 {
			err = r
		}
		*v = fileView{}
		viewCount[owner]--
		liveViews--
	}
	return err
}
func (p *page) unmapViews(owner, start, n uint64) int64 {
	if start&4095 != 0 || start >= userLimit || n == 0 || n > userLimit-start {
		return -22
	}
	end := start + round(n)
	if r := p.beforeCut(owner, start, end, 0); r < 0 {
		return r
	}
	if r := p.core(2, start, end-start, 0, 0); r < 0 {
		return r
	}
	return p.cutViews(owner, start, end)
}

func (p *page) attachView(v fileView) int64 {
	if liveViews != 0 {
		for i := range views {
			old := &views[i]
			if old.owner == 0 || holds[old.hold].inode != holds[v.hold].inode {
				continue
			}
			lo := max(v.off, old.off)
			hi := min(v.off+(v.end-v.start), old.off+(old.end-old.start))
			if lo < hi {
				if r := p.core(3, v.start+(lo-v.off), hi-lo, old.owner, old.start+(lo-old.off)); r < 0 {
					return r
				}
			}
		}
	}
	addView(v)
	return p.putHold(v.hold)
}
func (p *page) protectViews(owner, start, n, prot uint64) int64 {
	if start >= userLimit || n > userLimit-start {
		return -22
	}
	if prot&2 != 0 {
		if rc := checkShm(owner, start, start+n, true); rc < 0 {
			return rc
		}
	}
	if viewCount[owner] != 0 && prot&2 != 0 {
		for i := range views {
			v := &views[i]
			if v.owner == owner && v.start < start+n && start < v.end && !holds[v.hold].writable {
				return -13
			}
		}
	}
	if r := p.core(3, start, round(n), prot, 0); r < 0 {
		return r
	}
	for i := range rings[owner] {
		ctx := &rings[owner][i]
		if ctx.ring != 0 && !ctx.revoked && start <= ctx.ring && ctx.ring < start+round(n) {
			p.publishRing(ctx, ctx.level(p.ringHeader(ctx)))
		}
	}
	if viewCount[owner] != 0 && prot&2 != 0 {
		for i := range views {
			v := &views[i]
			if v.owner == owner && v.start < start+n && start < v.end {
				v.dirty = true
			}
		}
	}
	return 0
}

func (p *page) allocateFile(fd, mode, off, n uint64) int64 {
	if int64(off) < 0 || int64(n) <= 0 {
		return -22
	}
	if mode != 0 {
		return -95
	}
	if n > (1<<63-1)-off {
		return -27
	}
	if r := p.files(25, fd, 0, 0, 0); r < 0 {
		return r
	}
	ino := p[8]
	// The file service fills holes without exposing existing bytes to a
	// write-only descriptor. This never changes the open file offset.
	for n > 0 {
		k := min(n, p[3])
		if r := p.files(46, ino, off, k, 2); r != int64(k) {
			if r < 0 {
				return r
			}
			return -28
		}
		off += k
		n -= k
	}
	return 0
}

// Translate writes made through an fd back into its mapped pages. A
// file's overlapping views share frames across fork and independent mmap
// calls. The host selects the owner root without changing the running task.
func (p *page) refreshViews(ino, off, n uint64, clear bool) int64 {
	var zeroed uint64
	for i := range views {
		v := &views[i]
		if v.owner == 0 || holds[v.hold].inode != ino {
			continue
		}
		lo, hi := max(off, v.off), min(off+n, v.off+(v.end-v.start))
		for lo < hi {
			amount := min(hi-lo, p[3])
			base := lo - off
			if clear {
				base = 0
				if amount > zeroed {
					p.zero(amount)
					zeroed = amount
				}
			}
			if r := p.core(4, v.start+(lo-v.off), base, amount, 1+v.owner); r < 0 {
				return r
			}
			lo += amount
		}
	}
	return 0
}
func (p *page) resizeFile(fd, size uint64) int64 {
	if r := p.files(25, fd, 0, 0, 0); r < 0 {
		return r
	}
	ino, old := p[8], p[10]
	if r := p.fsops(46, fd, size, 0, 0, 0, 0); r < 0 {
		return r
	}
	if size != old {
		return p.refreshViews(ino, min(old, size), max(old, size)-min(old, size), true)
	}
	return 0
}

// musl may translate pwrite into a one-element pwritev2 with
// RWF_NOAPPEND. Cover scalar and vectored calls at the same boundary,
// before filling the transfer loan and after a successful write.
func (p *page) fileTransfer(owner, nr, fd, buf, count, off, flags uint64) int64 {
	write := nr == 64 || nr == 66 || nr == 68 || nr == 70 || nr == 287
	var ino uint64
	if liveViews != 0 && p.files(7, fd, 0, 0, 0) == 0 && p[9]&0170000 == 0100000 {
		ino = p[8]
		if !write {
			if r := p.syncFile(owner, 0, userLimit, ino); r < 0 {
				return r
			}
		}
	}
	var n int64
	switch nr {
	case 63, 64:
		n = p.readwrite(nr-60, fd, buf, count, 0)
	case 67, 68:
		n = p.readwrite(nr-49, fd, buf, count, off)
	default:
		n = p.vector(nr, fd, buf, count, off, flags)
	}
	if n > 0 && write && ino != 0 {
		if r := p.refreshViews(ino, p[8], uint64(n), false); r < 0 {
			return r
		}
	}
	return n
}
