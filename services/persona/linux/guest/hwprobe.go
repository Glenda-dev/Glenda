//go:build glendaguest

package guest

// The current product schedules Linux on one online CPU. Report only the
// baseline RV64GC instructions exposed by ELF HWCAP and the saved context.
// In particular, vector and optional acceleration are not enabled by a
// CPU model string. Unknown queries use the Linux (-1, 0) convention.
func (p *page) capability(key uint64) (value uint64, flags, known bool) {
	switch key {
	case 0, 1, 2: // SBI base extension
		return uint64(p.core(27, key, 0, 0, 0)), false, true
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

func (p *page) hwprobe(pairs, count, size, cpus, flags uint64) int64 {
	if flags > 1 || (size == 0) != (cpus == 0) || (flags == 1 && cpus == 0) {
		return -22
	}
	if count > p[3]/16 {
		return -7
	}
	selected := uint64(1)
	if cpus != 0 {
		// This CPU namespace has a single machine word in its cpumask.
		if size > 8 {
			size = 8
		}
		p.set(0, 0)
		if p.copyin(cpus, 0, size) < 0 {
			return -14
		}
		mask := p.word(0)
		selected = mask & 1
		if flags == 0 && selected == 0 {
			return -22
		}
		if flags == 1 && mask == 0 {
			selected = 1
		}
	}
	if count != 0 && p.copyin(pairs, 0, count*16) < 0 {
		return -14
	}
	for off := uint64(0); off < count*16; off += 16 {
		value, bits, known := p.capability(p.word(off))
		if !known {
			selected = 0
			p.set(off, ^uint64(0))
			p.set(off+8, 0)
		} else if flags == 0 {
			p.set(off+8, value)
		} else {
			want := p.word(off + 8)
			if bits && want&^value != 0 || !bits && want != value {
				selected = 0
			}
		}
	}
	if count != 0 && p.copyout(pairs, 0, count*16) < 0 {
		return -14
	}
	if flags == 1 {
		p.set(0, selected)
		return p.copyout(cpus, 0, size)
	}
	return 0
}
