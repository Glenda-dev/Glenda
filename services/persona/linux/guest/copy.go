//go:build glendaguest

package guest

const (
	transferMethod = 62
	spliceBit      = uint64(1) << 63
)

func (p *page) copyRange(owner, in, inPtr, out, outPtr, count, flags uint64) int64 {
	in, out = uint64(uint32(in)), uint64(uint32(out))
	if int32(in) < 0 || int32(out) < 0 {
		return -9
	}
	if inPtr|outPtr != 0 || uint32(flags) != 0 {
		// Linux resolves both fds before fetching any offset pointers.
		if p.files(17, in, 0, 0, 0) < 0 || p.files(17, out, 0, 0, 0) < 0 {
			return -9
		}
	}
	inPos, outPos := ^uint64(0), ^uint64(0)
	if inPtr != 0 {
		if p.copyin(inPtr, 0, 8) < 0 {
			return -14
		}
		inPos = p.word(0)
	}
	if outPtr != 0 {
		if p.copyin(outPtr, 0, 8) < 0 {
			return -14
		}
		outPos = p.word(0)
	}
	if uint32(flags) != 0 {
		return -22
	}
	if inPtr != 0 && int64(inPos) < 0 || outPtr != 0 && int64(outPos) < 0 {
		if inPtr != 0 && inPos+count < inPos || outPtr != 0 && outPos+count < outPos {
			return -75
		}
		return -22
	}
	if viewCount[owner] != 0 && p.files(7, in, 0, 0, 0) == 0 && p[9]&0170000 == 0100000 {
		if rc := p.syncFile(owner, 0, userLimit, p[8]); rc < 0 {
			return rc
		}
	}
	n := p.files(transferMethod, in|out<<32, inPos, outPos, count)
	if n <= 0 {
		return n
	}
	// Publish to mapped aliases before reusing the data loan for offsets.
	if liveViews != 0 {
		if rc := p.refreshViews(p[8], p[9], uint64(n), false); rc < 0 {
			return rc
		}
	}
	// A late copyout fault does not undo data or fd progress. Attempt both.
	rc := n
	if inPtr != 0 {
		p.set(0, inPos+uint64(n))
		if p.copyout(inPtr, 0, 8) < 0 {
			rc = -14
		}
	}
	if outPtr != 0 {
		p.set(0, outPos+uint64(n))
		if p.copyout(outPtr, 0, 8) < 0 {
			rc = -14
		}
	}
	return rc
}
