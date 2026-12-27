package guest

// The caller's loan can be only 8 KiB. Even one row per CPU can exceed
// that, so copy only the requested byte interval while rendering.
type cpuWindow struct {
	loan                 uint64
	skip, count, written uint64
}

func (w *cpuWindow) put(c byte) {
	if w.skip != 0 {
		w.skip--
	} else if w.written < w.count {
		(*buffer)(address(w.loan))[w.written] = c
		w.written++
	}
}
func (w *cpuWindow) text(s string) {
	for i := 0; i < len(s); i++ {
		w.put(s[i])
	}
}
func (w *cpuWindow) number(n uint64) {
	var digits [20]byte
	i := 0
	for {
		digits[i] = '0' + byte(n%10)
		i++
		n /= 10
		if n == 0 {
			break
		}
	}
	for i > 0 {
		i--
		w.put(digits[i])
	}
}
func (w *cpuWindow) times(row *[3]uint64) {
	w.number(row[0])
	w.text(" 0 ")
	w.number(row[1])
	w.put(' ')
	w.number(row[2])
	w.text(" 0 0 0 0 0 0\n")
}

func (p *page) cpuReport(base, off, count uint64) uint64 {
	w := cpuWindow{loan: p[2], skip: off, count: count}
	var online [4]uint64
	var rows [256][3]uint64
	var total [3]uint64
	var intr, ctxt, btime uint64
	if base == procStat {
		// Preserve the interrupt and boot-time fields of the existing
		// global sample. User, system, idle and context switches come from 20/12.
		n := call(p[0], 0, 20, 9, 0, 0, 0)
		if int64(n) < 0 {
			return n
		}
		if n != 48 {
			return ioError
		}
		for j := 0; j < 8; j++ {
			intr |= uint64((*buffer)(address(w.loan))[24+j]) << (8 * j)
			btime |= uint64((*buffer)(address(w.loan))[40+j]) << (8 * j)
		}
	}
	var size, limit uint64
	for index := uint64(0); index == 0 || index < size; index++ {
		id := call(p[0], 0, 20, 12, index, 0, 0)
		if int64(id) < 0 {
			return id
		}
		if index == 0 {
			size, limit = p[12], p[13]
		}
		if size == 0 || size > limit || limit > 256 || id >= limit || size != p[12] || limit != p[13] {
			return ioError
		}
		bit := uint64(1) << (id % 64)
		if online[id/64]&bit != 0 {
			return ioError
		}
		online[id/64] |= bit
		if base == procStat {
			for k := 0; k < 3; k++ {
				v := p[8+k]
				if total[k] > ^uint64(0)-v {
					return ioError
				}
				rows[id][k] = v
				total[k] += v
			}
			if ctxt > ^uint64(0)-p[11] {
				return ioError
			}
			ctxt += p[11]
		}
	}
	if base == procStat {
		w.text("cpu  ")
		w.times(&total)
	}
	first := true
	for id := uint64(0); id < limit; id++ {
		if online[id/64]&(1<<(id%64)) == 0 {
			continue
		}
		switch base {
		case sysOnline:
			if !first {
				w.put(',')
			}
			w.number(id)
			last := id
			for id+1 < limit && online[(id+1)/64]&(1<<((id+1)%64)) != 0 {
				id++
			}
			if last != id {
				w.put('-')
				w.number(id)
			}
			first = false
		case procCPU:
			w.text("processor\t: ")
			w.number(id)
			switch p[1] {
			case 62:
				w.text("\nmodel name\t: x86_64\n\n")
			case 183:
				w.text("\nCPU architecture: 8\n\n")
			case 243:
				w.text("\nmodel name\t: riscv64\n\n")
			case 258:
				w.text("\nmodel name\t: loongarch64\n\n")
			default:
				return ioError
			}
		case procStat:
			w.text("cpu")
			w.number(id)
			w.put(' ')
			w.times(&rows[id])
		}
	}
	if base == sysOnline {
		w.put('\n')
	}
	if base == procStat {
		w.text("intr ")
		w.number(intr)
		w.text("\nctxt ")
		w.number(ctxt)
		w.text("\nbtime ")
		w.number(btime)
		w.put('\n')
	}
	return w.written
}
