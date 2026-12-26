package guest

import "unsafe"

// The resident caller serializes this adapter. Only a verified task binding
// may reach dispatch. Application bytes never select the gate or its subject.
// Copy the borrowed carrier record into signed module data before taking
// addresses of packed fields. Gate grants never include the carrier stack.
var nativeRecord [32]uint64

func dispatch(p *[32]uint64) bool {
	nativeRecord = *p
	ok := request(&nativeRecord)
	for i := 14; i < 25; i++ {
		p[i] = nativeRecord[i]
	}
	return ok
}

func request(p *[32]uint64) bool {
	p[14], p[15], p[16] = 0, 0, 0
	for i := 17; i < 25; i++ {
		p[i] = 0
	}
	if p[5] < 8 || p[5] > 64 || p[1] == 0 || p[2] == 0 || p[3] == 0 {
		return false
	}
	switch p[6] {
	case 48:
		// Once the web carrier goes live this selector is intercepted before
		// Unix dispatch. Until then, no deferred registration can be admitted.
		p[14] = 1
		if p[1] == 3 && p[4] == 1 && p[5] == 28 && p[7] == p[31] && p[8] != 0 && narrow(p, 24) == 1 {
			p[14] = 4
		}
	case 1, 2, 10, 15:
		runtimeRequest(p)
	case 3, 4, 5, 6, 8, 9, 11:
		unixRequest(p)
	default:
		if p[6] < 0x10000 || p[6] >= 0x80000000 {
			return false
		}
		if p[4] == 1 || p[4] == 9 {
			runtimeRecorded(p)
		} else {
			portRequest(p)
		}
	}
	return true
}

// Packed IDL fields can straddle two aligned words. Callers first validate
// the entire signature, including the eight-byte logical handle.
func scalar(p *[32]uint64, at uint64) uint64 {
	i := 6 + at/8
	shift := (at % 8) * 8
	if shift == 0 {
		return p[i]
	}
	return (p[i] >> shift) | (p[i+1] << (64 - shift))
}
func narrow(p *[32]uint64, at uint64) uint64 { return uint64(uint32(scalar(p, at))) }

func unixResult(p *[32]uint64, r uint64) {
	if r >= ^uint64(4094) {
		p[14] = 0 - r
		return
	}
	p[15] = r
}

func unixRequest(p *[32]uint64) {
	op, n := p[4], p[5]
	switch p[6] {
	case 3:
		switch op {
		case 1:
			if n == 12 {
				switch uint32(p[7]) {
				case 0:
					p[15] = p[1]
					return
				case 1:
					p[15] = p[2]
					return
				case 2:
					va := call(p[0], 0, 18, 0, 0, 0, 0)
					if va != 0 && va&7 == 0 && va <= ^uint64(4095) {
						w := (*residentWindow)(residentPtr(va))
						if w[500] == 0x31414e47 && w[21] == p[1] {
							p[15] = w[23]
						}
					}
					return
				case 3:
					p[15] = p[1]
					return
				}
			}
		case 2:
			if n == 12 && narrow(p, 8) == 0 {
				unixResult(p, call(p[0], 0, 24, 0, 0, 0, 0))
				return
			}
		case 4:
			if n == 40 {
				unixResult(p, replaceProcess(p))
				return
			}
		case 6:
			if n == 36 && narrow(p, 8) == 0 {
				unixResult(p, call(p[0], 0, 25, uint64(uintptr(unsafe.Pointer(&p[7]))), n-8, op, 0))
				return
			}
		case 31, 32, 33, 34, 35, 36:
			if (op == 31 || op == 32 || op == 33) && n == 36 || (op == 34 || op == 36) && n == 24 || op == 35 && n == 40 {
				unixResult(p, call(p[0], 0, 26, uint64(uintptr(unsafe.Pointer(&p[7]))), n-8, op, 0))
				return
			}
		case 5:
			if n == 16 && p[7]>>32 <= 1 {
				unixResult(p, call(p[0], 0, 8, narrow(p, 8), p[7]>>32, 0, 0))
				return
			}
		case 11:
			if n == 12 && uint32(p[7]) < 4 {
				// The initial unprivileged task has matching real and effective IDs.
				p[15] = 1000
				return
			}
		case 17:
			if n == 32 {
				unixResult(p, readLimit(p))
				return
			}
		case 22:
			if n == 8 {
				return
			} // A synchronous B2 reply is a carrier scheduling boundary.
		case 44:
			if n == 16 {
				unixResult(p, hostInfo(p))
				return
			}
		default:
			p[14] = 38
			return
		}
	case 4:
		switch op {
		case 1:
			if n == 32 {
				readTime(p)
				return
			}
		case 3:
			if n == 36 {
				id, flags, form := narrow(p, 8), narrow(p, 12), narrow(p, 32)
				if id > 1 || flags > 1 || form > 1 || form == 0 && (id|flags) != 0 {
					p[14] = 22
					return
				}
				if call(p[0], 0, 1, scalar(p, 16), uint64(uintptr(unsafe.Pointer(&timeRecord))), 16, 0) != 0 {
					p[14] = 14
					return
				}
				sec, ns := timeRecord[0], timeRecord[1]
				if int64(sec) < 0 || ns >= 1000000000 || sec > (^uint64(0)-ns)/1000000000 {
					p[14] = 22
					return
				}
				unixResult(p, call(p[0], 0, 23, ^uint64(0), sec*1000000000+ns, scalar(p, 24), id<<1|flags))
				return
			}
		case 15:
			if n == 28 && narrow(p, 24) == 0 {
				unixResult(p, call(p[0], 0, 6, p[7], p[8], 0, 0))
				return
			}
		default:
			p[14] = 38
			return
		}
	case 5, 8, 9:
		if p[6] == 5 && op == 2 && n != 28 {
			p[14] = 22
			return
		}
		if p[6] == 5 && op == 2 && n == 28 && (narrow(p, 8) == 1 || narrow(p, 8) == 2) && call(p[0], 0, 18, 0, 0, 0, 0) == 0 {
			unixResult(p, call(p[0], 0, 7, scalar(p, 12), scalar(p, 20), narrow(p, 8), 0))
			return
		}
		unixResult(p, unixIO(p))
		return
	case 6:
		switch op {
		case 1:
			if n == 44 {
				prot, flags := narrow(p, 24), narrow(p, 28)
				// File-backed maps and fixed replacement need a separate authorization.
				if flags&0x20 == 0 || flags&0x10 != 0 || prot&^uint64(3) != 0 || narrow(p, 32) != 0xffffffff || scalar(p, 36) != 0 {
					p[14] = 13
					return
				}
				unixResult(p, call(p[0], 0, 3, p[7], p[8], prot, flags))
				return
			}
		case 2:
			if n == 28 && narrow(p, 24)&^uint64(3) == 0 {
				unixResult(p, call(p[0], 0, 4, p[7], p[8], narrow(p, 24), 0))
				return
			}
		case 3:
			if n == 24 {
				unixResult(p, call(p[0], 0, 5, p[7], p[8], 0, 0))
				return
			}
		default:
			p[14] = 38
			return
		}
	default:
		p[14] = 38
		return
	}
	p[14] = 22
}

var timeRecord [2]uint64

func readTime(p *[32]uint64) {
	id, form := narrow(p, 8), narrow(p, 28)
	if (form != 1 && form != 2) || id > 1 || scalar(p, 20) != 0 {
		p[14] = 22
		return
	}
	now := call(p[0], 0, 9, id, 0, 0, 0)
	if now >= ^uint64(4094) {
		unixResult(p, now)
		return
	}
	timeRecord[0] = now / 1000000000
	timeRecord[1] = now % 1000000000
	if form == 1 {
		timeRecord[1] /= 1000
	}
	unixResult(p, call(p[0], 0, 2, scalar(p, 12), uint64(uintptr(unsafe.Pointer(&timeRecord))), 16, 0))
}

// Keep the exposed soft and hard bounds equal to the UnixFiles table size.
// This profile does not delegate authority to increase either bound.
var fileLimit = [2]uint64{128, 128}

func readLimit(p *[32]uint64) uint64 {
	if pid := narrow(p, 8); pid != 0 && pid != p[1] {
		return ^uint64(2)
	}
	if narrow(p, 12) != 7 {
		return errUnsupported
	}
	if p[8] != 0 {
		return ^uint64(0)
	}
	if p[9] == 0 {
		return 0
	}
	return call(p[0], 0, 2, p[9], uint64(uintptr(unsafe.Pointer(&fileLimit))), 16, 0)
}

var systemName [6][65]byte

func setField(i int, name string) {
	for j := 0; j < len(name); j++ {
		systemName[i][j] = name[j]
	}
}

func hostInfo(p *[32]uint64) uint64 {
	if p[25] == 0 || p[26] < 64 || p[25] > ^uint64(0)-p[26] {
		return errInvalid
	}
	raw := (*[64]byte)(residentPtr(p[25]))
	systemName = [6][65]byte{}
	setField(0, "Glenda")
	setField(1, "localhost")
	setField(2, "1")
	setField(3, "Native ABI v1")
	switch uint16(raw[18]) | uint16(raw[19])<<8 {
	case 62:
		setField(4, "x86_64")
	case 183:
		setField(4, "aarch64")
	case 243:
		setField(4, "riscv64")
	case 258:
		setField(4, "loongarch64")
	default:
		return errInvalid
	}
	return call(p[0], 0, 2, p[7], uint64(uintptr(unsafe.Pointer(&systemName))), 390, 0)
}
