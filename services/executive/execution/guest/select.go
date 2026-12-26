package guest

// W3 snapshots the three bitsets before polling. All descriptor lookups use
// the current task's Files authority. The resident loan is used for copies,
// while the snapshot itself is private to this invocation.
func (w *residentWindow) selectNow(p *[32]uint64) uint64 {
	n, form := narrow(p, 8), narrow(p, 52)
	if n > 1024 || form > 1 {
		return errInvalid
	}
	words := (*[16]uint64)(residentPtr(w[2]))
	if mask := scalar(p, 44); mask != 0 {
		if form == 0 {
			return errInvalid
		}
		if call(p[0], 0, 1, mask, w[2], 16, 0) != 0 {
			return errFault
		}
		if words[0] != 0 {
			return errUnsupported
		}
	}
	to := scalar(p, 36)
	if to == 0 {
		return errUnsupported
	}
	if call(p[0], 0, 1, to, w[2], 16, 0) != 0 {
		return errFault
	}
	if words[0]|words[1] != 0 {
		return errUnsupported
	}
	if n == 0 {
		return 0
	}
	var in, out [3][16]uint64
	size := (n + 63) / 64
	for i := uint64(0); i < 3; i++ {
		va := scalar(p, 12+8*i)
		if va == 0 {
			continue
		}
		if call(p[0], 0, 1, va, w[2], size*8, 0) != 0 {
			return errFault
		}
		for j := uint64(0); j < size; j++ {
			in[i][j] = words[j]
		}
	}
	var count uint64
	for fd := uint64(0); fd < n; fd++ {
		slot, bit := fd/64, uint64(1)<<(fd%64)
		var mask uint64
		if in[0][slot]&bit != 0 {
			mask |= 1
		}
		if in[1][slot]&bit != 0 {
			mask |= 4
		}
		if in[2][slot]&bit != 0 {
			mask |= 2
		}
		if mask == 0 {
			continue
		}
		ready := call(p[0], 9, 21, fd, mask, 0, 0)
		if int64(ready) < 0 {
			return ready
		}
		if ready&32 != 0 {
			return ^uint64(8)
		}
		if mask&1 != 0 && ready&25 != 0 {
			out[0][slot] |= bit
			count++
		}
		if mask&4 != 0 && ready&12 != 0 {
			out[1][slot] |= bit
			count++
		}
		if mask&2 != 0 && ready&2 != 0 {
			out[2][slot] |= bit
			count++
		}
	}
	for i := uint64(0); i < 3; i++ {
		va := scalar(p, 12+8*i)
		if va == 0 {
			continue
		}
		for j := uint64(0); j < size; j++ {
			words[j] = out[i][j]
		}
		if call(p[0], 0, 2, va, w[2], size*8, 0) != 0 {
			return errFault
		}
	}
	return count
}
