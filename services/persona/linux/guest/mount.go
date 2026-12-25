//go:build glendaguest

package guest

// The namespace accepts only the known guest volumes. The service validates
// the target and type pair and commits mount state before returning success.
func (p *page) mount(n, a, b, c, d, e uint64) int64 {
	if p[28] != 0 {
		return -1
	}
	var length int64
	if n == 39 {
		d = b
		b = a
	} else if n == 40 {
		// Linux accepts the historical mount magic. MS_SILENT controls
		// kernel diagnostics only and is set by BusyBox mount by default.
		d = uint64(uint32(d))
		if d&0xffff0000 == 0xc0ed0000 {
			d &= 0xffff
		}
		d &^= 0x8000
		if d&4096 != 0 {
			c = a
		}
		if c != 0 {
			length = p.path(c)
			if length < 0 {
				return length
			}
			if length > 64 {
				return -22
			}
			for i := uint64(0); i < uint64(length); i++ {
				fsScratch[i] = p.get(i)
			}
		}
	} else {
		return -38
	}
	target := p.path(b)
	if target < 0 {
		return target
	}
	if target == 0 {
		return -2
	}
	for target > 1 && p.get(uint64(target)-1) == '/' {
		target--
	}
	for i := uint64(0); i < uint64(length); i++ {
		p.put(uint64(target)+i, fsScratch[i])
	}
	return p.call(9, 27, n, uint64(target), uint64(length), d)
}
