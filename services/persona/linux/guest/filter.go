package guest

// Classic BPF for Linux seccomp_data, a 64-byte little-endian record.
// There is no packet memory, indirect addressing, heap or host execution.
const (
	scKillProcess uint32 = 0x80000000
	scKillThread  uint32 = 0
	scTrap        uint32 = 0x00030000
	scErrno       uint32 = 0x00050000
	scNotify      uint32 = 0x7fc00000
	scTrace       uint32 = 0x7ff00000
	scLog         uint32 = 0x7ffc0000
	scAllow       uint32 = 0x7fff0000
	scAction      uint32 = 0xffff0000
)

type filterProgram struct {
	previous, count uint32
	code            [4096]uint64
}

type seccompData [8]uint64

// Each branch targets a later instruction. Intersect the scratch slots
// definitely written on all incoming paths before approving a read.
// The caller serializes installation and provides verifier scratch.
func (f *filterProgram) valid(initialized *[4096]uint16) bool {
	n := f.count
	if n == 0 || n > uint32(len(f.code)) {
		return false
	}
	for i := uint32(0); i < n; i++ {
		initialized[i] = 0xffff
	}
	initialized[0] = 0
	for pc := uint32(0); pc < n; pc++ {
		ins := f.code[pc]
		op, k := uint16(ins), uint32(ins>>32)
		written := initialized[pc]
		next := pc + 1
		switch op {
		case 0x06, 0x16: // RET K, RET A
			continue
		case 0x20: // LD W ABS
			if k&3 != 0 || k >= 64 {
				return false
			}
		case 0x00, 0x01, 0x80, 0x81, 0x07, 0x87: // immediate, length, TAX, TXA
		case 0x02, 0x03: // ST, STX
			if k >= 16 {
				return false
			}
			written |= 1 << k
		case 0x60, 0x61: // LD MEM, LDX MEM
			if k >= 16 || written&(1<<k) == 0 {
				return false
			}
		case 0x04, 0x0c, 0x14, 0x1c, 0x24, 0x2c, 0x3c, 0x44, 0x4c,
			0x54, 0x5c, 0x6c, 0x7c, 0x84, 0xa4, 0xac:
		case 0x34:
			if k == 0 {
				return false
			}
		case 0x64, 0x74:
			if k >= 32 {
				return false
			}
		case 0x05: // JA
			if k >= n-next {
				return false
			}
			next += k
		case 0x15, 0x1d, 0x25, 0x2d, 0x35, 0x3d, 0x45, 0x4d:
			yes := next + uint32(uint8(ins>>16))
			if yes >= n {
				return false
			}
			initialized[yes] &= written
			next += uint32(uint8(ins >> 24))
		default:
			return false
		}
		if next >= n {
			return false
		}
		initialized[next] &= written
	}
	return true
}

func (f *filterProgram) run(input *seccompData) uint32 {
	var a, x uint32
	var mem [16]uint32
	for pc := uint32(0); pc < f.count; pc++ {
		ins := f.code[pc]
		op, k := uint16(ins), uint32(ins>>32)
		src := k
		if op&8 != 0 {
			src = x
		}
		switch op {
		case 0:
			a = k
		case 1:
			x = k
		case 2:
			mem[k] = a
		case 3:
			mem[k] = x
		case 0x20:
			a = uint32(input[k>>3] >> ((k & 4) * 8))
		case 0x60:
			a = mem[k]
		case 0x61:
			x = mem[k]
		case 0x80:
			a = 64
		case 0x81:
			x = 64
		case 0x07:
			x = a
		case 0x87:
			a = x
		case 0x04, 0x0c:
			a += src
		case 0x14, 0x1c:
			a -= src
		case 0x24, 0x2c:
			a *= src
		case 0x34, 0x3c:
			if src == 0 {
				return scKillThread
			}
			a /= src
		case 0x44, 0x4c:
			a |= src
		case 0x54, 0x5c:
			a &= src
		case 0x64, 0x6c:
			a <<= src & 31
		case 0x74, 0x7c:
			a >>= src & 31
		case 0x84:
			a = -a
		case 0xa4, 0xac:
			a ^= src
		case 0x05:
			pc += k
		case 0x15, 0x1d, 0x25, 0x2d, 0x35, 0x3d, 0x45, 0x4d:
			test := op & 0xf0
			if test == 0x10 && a == src || test == 0x20 && a > src || test == 0x30 && a >= src || test == 0x40 && a&src != 0 {
				pc += uint32(uint8(ins >> 16))
			} else {
				pc += uint32(uint8(ins >> 24))
			}
		case 0x06:
			return k
		case 0x16:
			return a
		default:
			return scKillProcess
		}
	}
	return scKillProcess
}

// Unknown actions terminate the process. Compare signed action words;
// on ties the newest filter's data wins.
func combineFilter(current, candidate uint32) uint32 {
	switch candidate & scAction {
	case scKillProcess, scKillThread, scTrap, scErrno, scTrace, scNotify, scLog, scAllow:
	default:
		return scKillProcess
	}
	if int32(candidate&scAction) < int32(current&scAction) {
		return candidate
	}
	return current
}
