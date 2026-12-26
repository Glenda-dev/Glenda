package guest

import "unsafe"

const (
	errFault       = ^uint64(13)
	errInvalid     = ^uint64(21)
	errUnsupported = ^uint64(37)
	errAgain       = ^uint64(10)
)

// Kernel-provided resident dispatch window. Only the gateway supplies its VA;
// pointers carried in application fields must pass through the user copy gate.
type residentWindow [512]uint64

func residentPtr(v uint64) unsafe.Pointer { return *(*unsafe.Pointer)(unsafe.Pointer(&v)) }
func unixIO(p *[32]uint64) uint64 {
	va := call(p[0], 0, 18, 0, 0, 0, 0)
	if va == 0 || va&7 != 0 || va > ^uint64(4095) {
		return errUnsupported
	}
	w := (*residentWindow)(residentPtr(va))
	if w[500] != 0x31414e47 || w[2] == 0 || w[2]&7 != 0 || w[3] < 8192 || w[3] > 4<<20 || w[2] > ^uint64(0)-w[3] {
		return errFault
	}
	switch p[6] {
	case 5:
		return w.files(p)
	case 8:
		return w.wait(p)
	case 9:
		return w.socket(p)
	}
	return errUnsupported
}
func (w *residentWindow) path(p *[32]uint64, va uint64) uint64 {
	if va == 0 || va > ^uint64(4095) {
		return errFault
	}
	// Copy only as far as the page boundary. A valid NUL may immediately
	// precede a guard page, so a speculative full PATH_MAX copy is invalid.
	for off := uint64(0); off < 4096; {
		n := 4096 - ((va + off) & 4095)
		if n > 4096-off {
			n = 4096 - off
		}
		if call(p[0], 0, 1, va+off, w[2]+off, n, 0) != 0 {
			return errFault
		}
		end := off + n
		for off < end {
			if *(*byte)(residentPtr(w[2] + off)) == 0 {
				return off
			}
			off++
		}
	}
	return ^uint64(35)
}
func (w *residentWindow) io(p *[32]uint64, op, fd, va, n, offset uint64) uint64 {
	if n > w[3] {
		n = w[3]
	}
	if op == 4 || op == 19 {
		if n != 0 && call(p[0], 0, 1, va, w[2], n, 0) != 0 {
			return errFault
		}
	}
	rc := call(p[0], 9, op, fd, n, offset, 0)
	if op == 3 && rc == errAgain && w[7] == 0x314e4954 {
		return call(p[0], 0, 30, va, n, 0, 0)
	}
	if (op == 3 || op == 18) && int64(rc) > 0 {
		if rc > n || call(p[0], 0, 2, va, w[2], rc, 0) != 0 {
			return errFault
		}
	}
	return rc
}

func (w *residentWindow) stat(p *[32]uint64) uint64 {
	dir, path, flags, out, form := narrow(p, 8), scalar(p, 12), narrow(p, 20), scalar(p, 28), narrow(p, 36)
	var rc uint64
	if form == 1 {
		rc = call(p[0], 9, 7, dir, 0, 0, 0)
	} else if form == 3 || form == 4 {
		length := w.path(p, path)
		if int64(length) < 0 {
			return length
		}
		if flags&^uint64(0x1900) != 0 {
			return errInvalid
		}
		rc = call(p[0], 9, 8, dir, flags&0x1100, length, 0)
	} else {
		return errUnsupported
	}
	if int64(rc) < 0 {
		return rc
	}
	if form == 4 {
		// The LoongArch musl adapter requests basic statx fields.
		b := (*[32]uint64)(residentPtr(w[2]))
		for i := range b {
			b[i] = 0
		}
		b[0] = 4096<<32 | 0x7ff
		b[2], b[3] = w[13]|w[11]<<32, w[12]|w[9]<<32
		b[4], b[5], b[6] = w[8], w[10], w[14]
		b[8], b[12], b[14] = w[15], w[17], w[16]
		b[17] = 1 << 32
		return call(p[0], 0, 2, out, w[2], 256, 0)
	}
	// musl target kstat (the adapter converts to struct stat).
	b := (*[18]uint64)(residentPtr(w[2]))
	for i := range b {
		b[i] = 0
	}
	b[0], b[1], b[2], b[3], b[4] = 1, w[8], w[9]|w[13]<<32, w[11]|w[12]<<32, w[18]
	b[6], b[7], b[8] = w[10], 4096, w[14]
	b[9], b[11], b[13] = w[15], w[16], w[17]
	size := uint64(128)
	if w[1] == 62 {
		b[2], b[3], b[4], b[5] = w[13], w[9]|w[11]<<32, w[12], w[18]
		size = 144
	}
	return call(p[0], 0, 2, out, w[2], size, 0)
}
func (w *residentWindow) files(p *[32]uint64) uint64 {
	op, n, fd := p[4], p[5], narrow(p, 8)
	switch op {
	case 1, 2:
		if n == 28 {
			return w.io(p, op+2, fd, scalar(p, 12), scalar(p, 20), 0)
		}
	case 3:
		if n == 40 && scalar(p, 32) == 0 {
			length := w.path(p, scalar(p, 12))
			if int64(length) < 0 {
				return length
			}
			return call(p[0], 9, 1, fd, scalar(p, 20), length, narrow(p, 28))
		}
	case 4:
		if n == 12 {
			return call(p[0], 9, 2, fd, 0, 0, 0)
		}
	case 6:
		if n == 24 && narrow(p, 16) <= 2 {
			exact := uint64(1)
			if narrow(p, 16) == 0 {
				exact = 0
			}
			return call(p[0], 9, 10, fd, narrow(p, 12), narrow(p, 20), exact)
		}
	case 8:
		if n == 24 {
			return call(p[0], 9, 5, fd, scalar(p, 12), narrow(p, 20), 0)
		}
	case 9, 10:
		if n == 36 {
			return w.io(p, op+9, fd, scalar(p, 12), scalar(p, 20), scalar(p, 28))
		}
	case 11:
		if n == 40 && narrow(p, 36) < 2 && narrow(p, 32) == 0 {
			return w.vector(p, fd, scalar(p, 12), narrow(p, 20), narrow(p, 36) == 1)
		}
	case 12:
		if n == 48 && narrow(p, 44) == 0 && narrow(p, 40) == 0 && scalar(p, 24) == 0 {
			return w.sendfile(p, fd, scalar(p, 12), narrow(p, 20), p[10])
		}
	case 14:
		if n == 24 {
			return call(p[0], 9, 11, fd, narrow(p, 12), p[8], 0)
		}
	case 15:
		if n == 28 {
			req, arg := scalar(p, 12), scalar(p, 20)
			switch req {
			case 0x5421, 0x5452:
				if call(p[0], 0, 1, arg, w[2], 4, 0) != 0 {
					return errFault
				}
			case 0x541b:
			default:
				return ^uint64(24)
			}
			rc := call(p[0], 9, 22, fd, req, 4, 0)
			if rc == 0 && req == 0x541b {
				return call(p[0], 0, 2, arg, w[2], 4, 0)
			}
			return rc
		}
	case 20:
		if n == 29 && byte(p[9]>>32) == 1 {
			return call(p[0], 9, 25, fd, scalar(p, 20), 0, 0)
		}
	case 23:
		if n == 40 {
			return w.stat(p)
		}
	case 25:
		if n == 28 {
			mode, flags := narrow(p, 20), narrow(p, 24)
			if mode&^uint64(7) != 0 || flags&^uint64(0x1300) != 0 {
				return errInvalid
			}
			length := w.path(p, scalar(p, 12))
			if int64(length) < 0 {
				return length
			}
			rc := call(p[0], 9, 8, fd, flags&0x1100, length, 0)
			if int64(rc) < 0 {
				return rc
			}
			uid, gid := w[26], w[27]
			if flags&0x200 != 0 {
				uid, gid = w[28], w[29]
			}
			perms := w[9]
			if uid == 0 {
				if mode&1 != 0 && perms&0170000 != 0040000 && perms&0111 == 0 {
					return ^uint64(12)
				}
				return 0
			}
			if uid == w[11] {
				perms >>= 6
			} else if gid == w[12] {
				perms >>= 3
			}
			if perms&mode != mode {
				return ^uint64(12)
			}
			return 0
		}
	case 26:
		if n == 28 && narrow(p, 24) == 1 {
			count := narrow(p, 20)
			if count == 0 {
				return errInvalid
			}
			if count > w[3] {
				count = w[3]
			}
			rc := call(p[0], 9, 6, fd, count, 0, 0)
			if int64(rc) > 0 && (rc > count || call(p[0], 0, 2, scalar(p, 12), w[2], rc, 0) != 0) {
				return errFault
			}
			return rc
		}
	case 36:
		if n == 36 {
			length := w.path(p, scalar(p, 12))
			if int64(length) < 0 {
				return length
			}
			count := scalar(p, 28)
			rc := call(p[0], 9, 9, fd, count, length, 0)
			if int64(rc) > 0 && (rc > count || rc > w[3] || call(p[0], 0, 2, scalar(p, 20), w[2], rc, 0) != 0) {
				return errFault
			}
			return rc
		}
	case 27:
		if n == 24 {
			rc := call(p[0], 9, 13, p[8], 0, 0, 0)
			if int64(rc) > 0 && (rc > w[3] || call(p[0], 0, 2, p[7], w[2], rc, 0) != 0) {
				return errFault
			}
			return rc
		}
	case 28:
		if n == 21 {
			if byte(p[8]>>32) == 1 {
				return call(p[0], 9, 24, fd, 0, 0, 0)
			}
			length := w.path(p, scalar(p, 12))
			if int64(length) < 0 {
				return length
			}
			return call(p[0], 9, 12, length, 0, 0, 0)
		}
	case 30, 32:
		if n == 24 {
			return w.change(p, fd, scalar(p, 12), narrow(p, 20), op == 30)
		}
	default:
		return errUnsupported
	}
	return errInvalid
}

var ioVectors [1024][2]uint64

func (w *residentWindow) vector(p *[32]uint64, fd, vec, count uint64, write bool) uint64 {
	if count > 1024 {
		return errInvalid
	}
	if count == 0 {
		return 0
	}
	if call(p[0], 0, 1, vec, uint64(uintptr(unsafe.Pointer(&ioVectors))), count*16, 0) != 0 {
		return errFault
	}
	var n uint64
	for i := uint64(0); i < count && n < w[3]; i++ {
		length := ioVectors[i][1]
		if length > w[3]-n {
			length = w[3] - n
		}
		if write && length != 0 && call(p[0], 0, 1, ioVectors[i][0], w[2]+n, length, 0) != 0 {
			return errFault
		}
		n += length
	}
	if write {
		return call(p[0], 9, 4, fd, n, 0, 0)
	}
	rc := call(p[0], 9, 3, fd, n, 0, 0)
	if int64(rc) <= 0 {
		return rc
	}
	if rc > n {
		return errFault
	}
	var used uint64
	for i := uint64(0); i < count && used < rc; i++ {
		length := ioVectors[i][1]
		if length > rc-used {
			length = rc - used
		}
		if length != 0 && call(p[0], 0, 2, ioVectors[i][0], w[2]+used, length, 0) != 0 {
			return errFault
		}
		used += length
	}
	return used
}
func (w *residentWindow) wait(p *[32]uint64) uint64 {
	fd := narrow(p, 8)
	switch p[4] {
	case 1:
		if p[5] == 20 {
			pair := call(p[0], 9, 20, narrow(p, 16), 0, 0, 0)
			if int64(pair) < 0 {
				return pair
			}
			*(*uint64)(residentPtr(w[2])) = pair
			if call(p[0], 0, 2, p[7], w[2], 8, 0) != 0 {
				call(p[0], 9, 2, uint64(uint32(pair)), 0, 0, 0)
				call(p[0], 9, 2, pair>>32, 0, 0, 0)
				return errFault
			}
			return 0
		}
	case 2:
		if p[5] == 52 && narrow(p, 48) <= 1 {
			return call(p[0], 0, 31, uint64(uintptr(unsafe.Pointer(&p[7]))), 44, 0, 0)
		}
	case 3:
		if p[5] == 56 {
			return call(p[0], 0, 31, uint64(uintptr(unsafe.Pointer(&p[7]))), 48, 3, 0)
		}
	case 4:
		if p[5] == 20 && narrow(p, 16) == 1 {
			return call(p[0], 9, 35, fd, 0, 0, 0)
		}
	case 5:
		if p[5] == 28 {
			op := narrow(p, 12)
			if op != 2 {
				size := uint64(16)
				if w[1] == 62 {
					size = 12
				}
				if call(p[0], 0, 1, scalar(p, 20), w[2], size, 0) != 0 {
					return errFault
				}
				if size == 12 {
					event := (*[4]uint32)(residentPtr(w[2]))
					event[1], event[2], event[3] = 0, event[1], event[2]
				}
			}
			return call(p[0], 9, 36, fd, op, narrow(p, 16), 0)
		}
	case 6:
		if p[5] == 52 && narrow(p, 48) == 1 && scalar(p, 32) == 0 {
			max := narrow(p, 20)
			if max == 0 || max > 0x7fffffff {
				return errInvalid
			}
			if max > w[3]/16 {
				max = w[3] / 16
			}
			rc := call(p[0], 9, 37, fd, max, 0, 0)
			if int64(rc) > 0 {
				if rc > max {
					return errFault
				}
				size := uint64(16)
				if w[1] == 62 {
					size = 12
					for i := uint64(0); i < rc; i++ {
						src := (*[4]uint32)(residentPtr(w[2] + 16*i))
						dst := (*[3]uint32)(residentPtr(w[2] + 12*i))
						dst[0], dst[1], dst[2] = src[0], src[2], src[3]
					}
				}
				if call(p[0], 0, 2, scalar(p, 12), w[2], rc*size, 0) != 0 {
					return errFault
				}
			}
			if rc == 0 && narrow(p, 24) != 0 {
				until := ^uint64(0)
				if int32(narrow(p, 24)) > 0 {
					now := call(p[0], 0, 9, 1, 0, 0, 0)
					if int64(now) < 0 {
						return now
					}
					delta := narrow(p, 24) * 1000000
					if delta < until-now {
						until = now + delta
					}
				}
				return call(p[0], 0, 23, fd, until, scalar(p, 12), max)
			}
			return rc
		}
	case 7:
		if p[5] == 44 {
			return call(p[0], 0, 22, uint64(uintptr(unsafe.Pointer(&p[7]))), 36, 0, 0)
		}
	case 10:
		if p[5] == 16 {
			return call(p[0], 9, 34, fd, narrow(p, 12), 0, 0)
		}
	default:
		return errUnsupported
	}
	return errInvalid
}

// F12 owns both descriptions in one provider transaction. Probe the
// optional offset for writeback before admitting any external socket effect.
func (w *residentWindow) sendfile(p *[32]uint64, src, posptr, dst, count uint64) uint64 {
	g := p[0]
	pos := ^uint64(0)
	if posptr != 0 {
		if call(g, 0, 1, posptr, w[2], 8, 0) != 0 {
			return errFault
		}
		pos = *(*uint64)(residentPtr(w[2]))
		if int64(pos) < 0 {
			return errInvalid
		}
		if call(g, 0, 2, posptr, w[2], 8, 0) != 0 {
			return errFault
		}
	}
	sent := call(g, 9, 63, src, dst, pos, count)
	if int64(sent) > 0 && posptr != 0 {
		*(*uint64)(residentPtr(w[2])) = pos + sent
		if call(g, 0, 2, posptr, w[2], 8, 0) != 0 {
			return errFault
		}
	}
	return sent
}

func (w *residentWindow) change(p *[32]uint64, fd, path, mode uint64, create bool) uint64 {
	length := w.path(p, path)
	if int64(length) < 0 {
		return length
	}
	if length == 0 {
		return ^uint64(1)
	}
	parent := call(p[0], 9, 23, fd, length, 0, 0)
	if int64(parent) < 0 {
		return parent
	}
	if w[18] == 0 || w[18] > 255 {
		return errFault
	}
	// Native mount mutation is limited to an owned writable directory.
	if w[11] != w[28] || w[9]&0300 != 0300 || w[9]&01000 != 0 {
		return ^uint64(12)
	}
	if !create {
		if mode&^uint64(0x200) != 0 {
			return errInvalid
		}
		return call(p[0], 9, 49, parent, mode>>9, w[18], 0)
	}
	w[11], w[12] = w[28], w[29]
	rc := call(p[0], 9, 47, parent, 0040000|(mode&0777&^w[30]), w[18], 0)
	if int64(rc) < 0 {
		return rc
	}
	return 0
}
