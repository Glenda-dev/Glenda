package guest

const hostedBase = 0xfffffffec0000000

// The supervisor authenticates the entire immutable file first. This
// single-carrier profile accepts only the contiguous, fixed-address layout
// emitted by pack.py. Check the original container before touching RAM.
func bootPayload(p []uint64) bool {
	ram, n, src, size, mode := p[1], p[2], p[3], p[4], p[6]
	if p[5] != 0 || mode < 1 || mode > 2 || n != ramBytes || !validRange(ram, n) ||
		size < 4096 || size > dataBase-ramBase+4096 || !validRange(src, size) || intersects(ram, n, src, size) {
		return false
	}
	b := data(src, size)
	base, features := uint64(ramBase), uint64(1<<11)
	if mode == 2 {
		base, features = hostedBase, 1<<10
	}
	if le64(b) != 0x13150484b || le64(b[8:]) != 183|(mode+1)<<16|12<<32 ||
		le64(b[16:]) != size || le64(b[72:]) != features {
		return false
	}
	entry, stack, tls, stride, bind, limit := le64(b[24:]), le64(b[32:]), le64(b[40:]), le64(b[48:]), le64(b[56:]), le64(b[64:])
	last, offset := uint64(176), uint64(0)
	for i := 80; i < 176; i += 32 {
		pos, file, mem := le64(b[i+8:]), le64(b[i+16:]), le64(b[i+24:])
		if le64(b[i:]) != base+offset || pos != 4096+offset || pos > size || file == 0 || file > size-pos ||
			file > mem || mem%4096 != 0 || mem > dataBase-ramBase-offset {
			return false
		}
		for _, v := range b[last:pos] {
			if v != 0 {
				return false
			}
		}
		last = pos + file
		offset += mem
	}
	rx, ro, rw := le64(b[104:]), le64(b[136:]), le64(b[168:])
	if last != size || rx > 2<<20 || le64(b[96:]) != rx || entry%4 != 0 || entry > rx-4 {
		return false
	}
	if mode == 1 {
		if stack|tls|stride|bind|limit != 0 {
			return false
		}
	} else if !validRoles(p) || stack != 65536 || tls%16 != 0 || stride != 4096 || tls < le64(b[160:]) || tls > rw-stride ||
		bind%8 != 0 || bind < le64(b[128:]) || bind > ro || limit != 1024 || ro-bind < limit+khTotal {
		return false
	}
	p[3], p[4], p[5] = src+4096, size-4096, rx
	if !bootHosted(p) {
		return false
	}
	clear(machine.mem(ramBase+size-4096, offset-(size-4096)))
	if mode == 2 {
		dst := machine.mem(ramBase+rx+bind, limit+khTotal)
		words(dst, 0x13153484b, (64+32*p[13])|p[13]<<32, khInstance, khGen)
		words(dst[32:], base+rx+bind+limit, khTotal, base+rx+ro+tls, stride)
		copy(dst[64:limit], data(p[12], 32*p[13]))
		copy(dst[limit:], machine.mem(khBase, khTotal))
	}
	p[1] += entry
	p[4], p[5], p[6], p[7], p[8], p[9], p[10], p[11] = rx, ro, rw, stack, entry, bind, tls, stride
	return true
}

// Entries are immutable, already installed by the supervisor in the bound
// space. Kind 7 is queried from StartInfo and cannot carry a local handle.
func validRoles(p []uint64) bool {
	addr, count := p[12], p[13]
	if count < 6 || count > 30 || !validRange(addr, 32*count) || intersects(p[1], p[2], addr, 32*count) {
		return false
	}
	roles := data(addr, 32*count)
	var seen uint64
	for i := uint64(0); i < count; i++ {
		r := roles[i*32:]
		k := le32(r)
		rights := uint64(1 << 10)
		switch k {
		case 1:
			rights = 1<<11 | 1<<15
		case 2:
			rights = 1<<12 | 1<<13
		case 3, 4, 5, 6:
		case 7:
			rights = 1
		default:
			return false
		}
		if (k != 5 && le32(r[4:]) != 0) || (le64(r[8:]) == 0) != (k == 7) || le64(r[16:]) != rights || le64(r[24:]) == 0 {
			return false
		}
		for j := uint64(0); j < i; j++ {
			if le64(roles[j*32:]) == le64(r) {
				return false
			}
		}
		seen |= 1 << k
	}
	return seen&0xde == 0xde
}
