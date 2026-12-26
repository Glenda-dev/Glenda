//go:build glendaguest

package guest

// Keep the Linux pointers on this side of the gate. The resident validates
// descriptions and commits both mount data and VFS attributes.
func (p *page) mountAPI(t *task, n, a, b, c, d, e uint64) int64 {
	fd := uint64(uint32(a))
	cflags := uint64(uint32(c))
	if n == 428 {
		if cflags & ^uint64(0x80000|0x100|0x800|0x1000|0x8000|1) != 0 || cflags&0x8001 == 0x8000 {
			return -22
		}
		if cflags&1 != 0 {
			if t.euid != 0 || t.capBound&(1<<21) == 0 {
				return -1
			}
			return -38 // let libmount select the legacy bind implementation
		}
		if cflags&0x1000 != 0 {
			return -95
		}
		return p.openAt(t, a, b, 0x200000|cflags&0x80000|(cflags&0x100)<<9, 0)
	}
	// libmount probes mount_setattr(-1, NULL, 0, NULL, 0). Linux validates
	// attr size before touching either pointer.
	if n == 442 && (cflags & ^uint64(0x9900) != 0 || e < 32) {
		return -22
	}
	if t.euid != 0 || t.capBound&(1<<21) == 0 {
		return -1
	}
	switch n {
	case 430:
		k := p.path(a)
		if k < 0 {
			return k
		}
		return p.call(9, 27, n, uint64(k), uint64(uint32(b)), 0)
	case 431:
		cmd := uint64(uint32(b))
		if cmd == 6 || cmd == 7 {
			if c|d|uint64(uint32(e)) != 0 {
				return -22
			}
			return p.call(9, 27, n, fd, cmd, 0)
		}
		if cmd > 1 {
			return -95
		}
		if c == 0 || (cmd == 1) != (d != 0) || uint32(e) != 0 {
			return -22
		}
		k := p.cstring(c, 256, -22)
		if k < 0 {
			return k
		}
		var v int64
		if cmd == 1 {
			for i := uint64(0); i < uint64(k); i++ {
				fsScratch[i] = p.get(i)
			}
			v = p.cstring(d, 4096, -22)
			if v < 0 {
				return v
			}
			for i := uint64(0); i < uint64(k); i++ {
				p.put(uint64(v)+i, fsScratch[i])
			}
		}
		// Only the persona has the sysinfo capability. Supply physical
		// pages for a percentage without granting unix-files core access.
		var pages uint64
		if v > 0 && p.get(uint64(v)-1) == '%' {
			total := p.core(20, 0, 0, 0, 0)
			if total < 0 {
				return total
			}
			pages = uint64(total) >> 12
		}
		return p.call(9, 27, n, fd, cmd, pages<<32|uint64(k)<<16|uint64(v))
	case 432:
		return p.call(9, 27, n, fd, uint64(uint32(b)), cflags)
	}
	k := p.path(b)
	if k < 0 {
		return k
	}
	if k != 0 {
		return -95
	}
	switch n {
	case 429:
		if uint32(e) != 4 {
			return -22
		}
		k = p.path(d)
		if k < 0 {
			return k
		}
		if k == 0 {
			return -2
		}
		if p.get(0) != '/' {
			return -95
		}
		return p.call(9, 27, n, fd, uint64(k), 0)
	case 433:
		if cflags&^15 != 0 {
			return -22
		}
		if cflags&8 == 0 {
			return -2
		}
		return p.call(9, 27, n, fd, cflags&1, 0)
	default: // mount_setattr on an existing or detached mount root
		if cflags != 0x1000 {
			return -22
		}
		if e > 32 {
			return -7
		}
		if p.copyin(d, 0, 32) < 0 {
			return -14
		}
		if p.word(16) != 0 {
			return -95
		}
		return p.call(9, 27, n, fd, p.word(0), p.word(8))
	}
}
