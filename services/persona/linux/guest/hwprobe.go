//go:build glendaguest

package guest

// Report only the baseline RV64GC instructions admitted by HWCAP and
// the saved context. The SBI machine IDs may differ across harts.
func (p *page) capability(key uint64) (value uint64, flags, known bool) {
	switch key {
	case 3:
		return 1, true, true // base IMA
	case 4:
		return 3, true, true // F/D and C
	case 5, 9:
		return 0, false, true // unmeasured misaligned performance
	case 7:
		return (1 << 38) - 1, false, true // low Sv39 half
	case 8:
		return uint64(p.core(27, 3, 0, 0, 0)), false, true
	}
	return 0, false, false
}

// Linux returns -1 for a scalar key when the selected harts disagree.
// WHICH_CPUS instead removes the mismatching harts from the input mask.
func (p *page) probeID(selected *cpuSet, key, want, flags uint64) uint64 {
	var value uint64
	first := true
	for i := uint64(0); i < 4; i++ {
		word := selected[i]
		for n := uint64(0); word != 0; n++ {
			if word&1 != 0 {
				v := uint64(p.core(27, key, 64*i+n, 0, 0))
				if flags != 0 {
					if v != want {
						selected[i] &^= 1 << n
					}
				} else if first {
					value, first = v, false
				} else if value != v {
					return ^uint64(0)
				}
			}
			word >>= 1
		}
	}
	return value
}

func (p *page) hwprobe(pairs, count, size, cpus, flags uint64) int64 {
	if flags > 1 || (size == 0 && cpus != 0) || (flags == 1 && (cpus == 0 || size == 0)) {
		return -22
	}
	if count > p[3]/16 {
		return -7
	}
	var online cpuSet
	width := p.onlineMask(&online)
	if width < 0 {
		return width
	}
	selected := online
	if size != 0 {
		if size > uint64(width) {
			size = uint64(width)
		}
		p.zero(uint64(width))
		if p.copyin(cpus, 0, size) < 0 {
			return -14
		}
		var any uint64
		for i := uint64(0); i*8 < uint64(width); i++ {
			mask := p.word(i * 8)
			any |= mask
			selected[i] &= mask
		}
		if flags == 0 && selected.empty() {
			return -22
		}
		if flags == 1 && any == 0 {
			selected = online
		}
	}
	if count != 0 && p.copyin(pairs, 0, count*16) < 0 {
		return -14
	}
	for off := uint64(0); off < count*16; off += 16 {
		key, want := p.word(off), p.word(off+8)
		if key <= 2 {
			v := p.probeID(&selected, key, want, flags)
			if flags == 0 {
				p.set(off+8, v)
			}
			continue
		}
		value, bits, known := p.capability(key)
		if !known {
			p.set(off, ^uint64(0))
			p.set(off+8, 0)
			if flags == 1 {
				selected = cpuSet{}
				if p.copyout(pairs+off, off, 16) < 0 {
					return -14
				}
			}
		} else if flags == 0 {
			p.set(off+8, value)
		} else if bits && want&^value != 0 || !bits && want != value {
			selected = cpuSet{}
		}
	}
	if flags == 0 {
		if count != 0 && p.copyout(pairs, 0, count*16) < 0 {
			return -14
		}
		return 0
	}
	for i := uint64(0); i*8 < size; i++ {
		p.set(i*8, selected[i])
	}
	return p.copyout(cpus, 0, size)
}
