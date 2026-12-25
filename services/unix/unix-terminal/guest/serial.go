package guest

const console = 7

// Keep the transport's read-ahead raw. In particular, a canonical line or
// signal may stop processing in the middle of a packed receive. Interpret
// its suffix only under the termios settings of the next operation.
func (t *terminal) receive(g, limit uint64) uint64 {
	if t.hung {
		return ioError
	}
	if t.rxCount == 0 {
		if limit > 7 {
			limit = 7
		}
		v := call(g, console, 2, limit, 0, 0, 0)
		if v == ioError {
			t.hung = true
		}
		if int64(v) < 0 {
			return v
		}
		if v>>56 == 0 || v>>56 > limit {
			return ioError
		}
		t.rxCount = v >> 56
		t.rx = v
	}
	c := t.rx & 255
	t.rx >>= 8
	t.rxCount--
	return c
}

// Echo and transformed newlines must not overwrite a borrowed ioctl or
// write buffer. Inline output is independent of that loan.
func inline(g, data, n uint64) uint64 {
	for n != 0 {
		r := call(g, console, 4, data, n, 0, 0)
		if int64(r) < 0 {
			return r
		}
		if r == 0 || r > n {
			return ioError
		}
		data >>= 8 * r
		n -= r
	}
	return 0
}

// Transfer runs of unmodified bytes directly from the existing loan.
// Advance the caller's position only by consumed source bytes.
func (t *terminal) serialWrite(g uint64, b loan, n uint64) uint64 {
	translate := t.output&(opost|onlcr) == opost|onlcr
	var pos uint64
	for pos < n {
		run := n - pos
		if run > 4096 {
			run = 4096
		}
		if translate {
			for i := uint64(0); i < run; i++ {
				if b.get(pos+i) == '\n' {
					run = i
					break
				}
			}
		}
		var r uint64
		if run == 0 {
			r = inline(g, '\r'|'\n'<<8, 2)
			if r == 0 {
				pos++
				continue
			}
		} else {
			r = call(g, console, 3, pos, run, 0, 0)
			if r > 0 && r <= run {
				pos += r
				if r < run {
					return pos
				}
				continue
			}
			if int64(r) >= 0 {
				r = ioError
			}
		}
		if pos == 0 {
			return r
		}
		return pos
	}
	return pos
}
