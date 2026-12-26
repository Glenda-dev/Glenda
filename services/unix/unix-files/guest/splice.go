package guest

const (
	peekPipe    = 7
	consumePipe = 8
	pipeBytes   = 8192
	pipeAgain   = ^uint64(10)
	pipeBroken  = ^uint64(31)
)

// Wait metadata is a readiness direction, never a retained loan. The
// caller parks only blocking pipe transfers, then retries both descriptors.
func waitPipe(p *page, src, dst *description, direction uint64) uint64 {
	p[8] = 0
	if !(src.kind == pipe && src.flags&nonblock != 0 || dst.kind == pipe && dst.flags&nonblock != 0) {
		p[8] = direction
	}
	return pipeAgain
}

func (o *description) spliceFile() bool {
	return o.kind == regular && (o.inode < devNull || o.inode >= ramBase)
}

func (t *task) splice(p *page, pair, inPos, outPos, count uint64) uint64 {
	in, out := uint64(uint32(pair)), pair>>32
	if in >= limit || out >= limit || t.files[in].index == 0 || t.files[out].index == 0 {
		return badFD
	}
	src, dst := &objects[t.files[in].index], &objects[t.files[out].index]
	if (src.flags|dst.flags)&pathOnly != 0 || src.flags&3 == 1 || dst.flags&3 == 0 {
		return badFD
	}
	readPipe, writePipe := src.kind == pipe, dst.kind == pipe
	moveIn, moveOut := inPos == ^uint64(0), outPos == ^uint64(0)
	if readPipe && !moveIn || writePipe && !moveOut {
		return illegalSeek
	}
	if !readPipe && !writePipe || readPipe && writePipe && src.inode == dst.inode ||
		!readPipe && !src.spliceFile() || !writePipe && (!dst.spliceFile() || dst.flags&appendMode != 0) {
		return invalid
	}
	if !writePipe && p.volumeFlags(dst.inode)&1 != 0 {
		return readOnly
	}
	if moveIn {
		inPos = src.offset
	}
	if moveOut {
		outPos = dst.offset
	}
	if int64(inPos) < 0 || int64(outPos) < 0 {
		return invalid
	}
	if count == 0 {
		return 0
	}
	if count > pipeBytes {
		count = pipeBytes
	}
	if count > p[3] {
		return fault
	}
	if !writePipe {
		if outPos == 1<<63-1 {
			return ^uint64(26)
		}
		if count > 1<<63-1-outPos {
			count = 1<<63 - 1 - outPos
		}
	}
	// One authorized, serialized UnixFiles call spans both legs. Never
	// dequeue on a failed destination write or keep state across a wait.
	got := count
	if readPipe {
		got = p.ipc(peekPipe, src.inode, count, 0)
		if got == pipeAgain {
			return waitPipe(p, src, dst, 1)
		}
		if int64(got) < 0 {
			return got
		}
		if got > count {
			return ioError
		}
	}
	if writePipe {
		status := p.ipc(5, dst.inode, 1, 4)
		if int64(status) < 0 {
			return status
		}
		if status&8 != 0 {
			return pipeBroken
		}
		if got == 0 {
			return 0
		}
		if status&4 == 0 {
			return waitPipe(p, src, dst, 4)
		}
		used := p.ipc(6, dst.inode, 0, 0)
		if used >= pipeBytes {
			return ioError
		}
		if got > pipeBytes-used {
			got = pipeBytes - used
		}
	}
	if !readPipe {
		got = src.transfer(p, 18, got, inPos, 0)
	}
	if int64(got) <= 0 {
		p[8] = 0
		return got
	}
	var wrote uint64
	if writePipe {
		wrote = p.ipc(3, dst.inode, got, 0)
	} else {
		wrote = dst.transfer(p, 19, got, outPos, 0)
	}
	if int64(wrote) <= 0 {
		p[8] = 0
		return wrote
	}
	if wrote > got {
		return ioError
	}
	if readPipe {
		if p.ipc(consumePipe, src.inode, wrote, 0) != wrote {
			return ioError
		}
	} else if moveIn {
		src.offset = inPos + wrote
	}
	p[8], p[9] = 0, 0
	if !writePipe {
		if moveOut {
			dst.offset = outPos + wrote
		}
		p[8], p[9] = dst.inode, outPos
	}
	src.notify(t.files[in].index, 1)
	dst.notify(t.files[out].index, 2)
	return wrote
}
