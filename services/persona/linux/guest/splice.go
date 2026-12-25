//go:build glendaguest

package guest

func (p *page) splice(t *task, in, inPtr, out, outPtr, count, flags uint64) int64 {
	if count == 0 {
		return 0
	}
	flags = uint64(uint32(flags))
	if flags&^15 != 0 {
		return -22
	}
	in, out = uint64(uint32(in)), uint64(uint32(out))
	if int32(in) < 0 || int32(out) < 0 {
		return -9
	}
	inPos, outPos := ^uint64(0), ^uint64(0)
	if inPtr|outPtr != 0 {
		a, b := p.files(17, in, 0, 0, 0), p.files(17, out, 0, 0, 0)
		if a < 0 || b < 0 {
			return -9
		}
		const pipeKind = 4
		if inPtr != 0 && a == pipeKind || outPtr != 0 && b == pipeKind {
			return -29
		}
		if inPtr != 0 {
			if p.copyin(inPtr, 0, 8) < 0 {
				return -14
			}
			inPos = p.word(0)
			if int64(inPos) < 0 {
				return -22
			}
		}
		if outPtr != 0 {
			if p.copyin(outPtr, 0, 8) < 0 {
				return -14
			}
			outPos = p.word(0)
			if int64(outPos) < 0 {
				return -22
			}
		}
	}
	owner := p.groupSlot(t)
	if viewCount[owner] != 0 && p.files(7, in, 0, 0, 0) == 0 && p[9]&0170000 == 0100000 {
		if rc := p.syncFile(owner, 0, userLimit, p[8]); rc < 0 {
			return rc
		}
	}
	n := p.files(transferMethod, spliceBit|in|out<<32, inPos, outPos, count)
	if n == -11 && flags&2 == 0 && (p[8] == 1 || p[8] == 4) {
		// A splice can make partial progress with just one free byte.
		fd := in
		write := p[8] == 4
		if write {
			fd = out
		}
		t.ioCount = 1
		return p.parkIO(t, fd, write)
	}
	if n == -32 {
		p.proc(11, p[22], 13, 0, 0)
	}
	if n <= 0 {
		return n
	}
	// Data is committed even if the offset pointer later faults.
	notifyIO(76)
	if liveViews != 0 && p[8] != 0 {
		if rc := p.refreshViews(p[8], p[9], uint64(n), false); rc < 0 {
			return rc
		}
	}
	if inPtr != 0 {
		p.set(0, inPos+uint64(n))
		if p.copyout(inPtr, 0, 8) < 0 {
			return -14
		}
	}
	if outPtr != 0 {
		p.set(0, outPos+uint64(n))
		if p.copyout(outPtr, 0, 8) < 0 {
			return -14
		}
	}
	return n
}
