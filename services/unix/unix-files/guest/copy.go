package guest

const (
	transferMethod = 62
	spliceBit      = uint64(1) << 63
)

// Transfer carries two nonnegative descriptor numbers, source first. All ones
// in either position field selects that open description's current offset.
// Both transfers use explicit positions so a short write consumes exactly
// the committed input, even when dup/fork shares either description.
func (t *task) copyRange(p *page, pair, inPos, outPos, count uint64) uint64 {
	in, out := uint64(uint32(pair)), pair>>32
	if in >= limit || out >= limit || t.files[in].index == 0 || t.files[out].index == 0 {
		return badFD
	}
	src, dst := &objects[t.files[in].index], &objects[t.files[out].index]
	if (src.flags|dst.flags)&pathOnly != 0 {
		return badFD
	}
	if src.kind == directory || dst.kind == directory {
		return isDir
	}
	if src.kind != regular || dst.kind != regular {
		return invalid
	}
	if src.flags&3 == 1 || dst.flags&3 == 0 || dst.flags&appendMode != 0 {
		return badFD
	}
	a, b := src.inode, dst.inode
	if a >= devNull && a < ramBase || b >= devNull && b < ramBase {
		return invalid
	}
	if (a >= ramBase) != (b >= ramBase) || a >= ramBase && p.ram().volume(a) != p.ram().volume(b) {
		return crossDevice
	}
	if p.volumeFlags(b)&1 != 0 {
		return readOnly
	}
	moveIn, moveOut := inPos == ^uint64(0), outPos == ^uint64(0)
	if moveIn {
		inPos = src.offset
	}
	if moveOut {
		outPos = dst.offset
	}
	if inPos+count < inPos || outPos+count < outPos {
		return ^uint64(74)
	}
	if int64(inPos) < 0 || int64(outPos) < 0 {
		return invalid
	}
	const maxOffset = 1<<63 - 1
	if outPos == maxOffset {
		return ^uint64(26)
	}
	if count > maxOffset-outPos {
		count = maxOffset - outPos
	}
	if count == 0 {
		return 0
	}
	// Bind aliases and hard links refer to the same underlying inode.
	// Clip at EOF before overlap testing, but never hide overlap beyond
	// the first loan when the application requested a larger range.
	if a&^bound == b&^bound {
		if rc := src.stat(p); int64(rc) < 0 {
			return rc
		}
		if inPos >= p[10] {
			return 0
		}
		if count > p[10]-inPos {
			count = p[10] - inPos
		}
		if inPos < outPos+count && outPos < inPos+count {
			return invalid
		}
	}
	if count > p[3] {
		count = p[3]
	}
	got := src.transfer(p, 18, count, inPos, 0)
	if int64(got) <= 0 {
		return got
	}
	wrote := dst.transfer(p, 19, got, outPos, 0)
	if int64(wrote) <= 0 {
		return wrote
	}
	if moveIn {
		src.offset = inPos + wrote
	}
	if moveOut {
		dst.offset = outPos + wrote
	}
	p[8], p[9] = b, outPos
	src.notify(t.files[in].index, 1)
	dst.notify(t.files[out].index, 2)
	return wrote
}
