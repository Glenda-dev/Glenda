package guest

import "unsafe"

// Snapshot an absolute path and argv/env strings before requesting replacement.
// The kernel admits only immutable, authorized FatELF members of the boot root.
var executable [4096]byte
var arguments [16384]byte
var addressSlot uint64

func vectorStrings(p *[32]uint64, vec uint64, used, limit uint64) (uint64, uint64) {
	if vec == 0 {
		return used, 0
	}
	for i := uint64(0); i <= limit; i++ {
		if vec > ^uint64(7) || call(p[0], 0, 1, vec, uint64(uintptr(unsafe.Pointer(&addressSlot))), 8, 0) != 0 {
			return used, errFault
		}
		vec += 8
		if addressSlot == 0 {
			return used, i
		}
		if i == limit {
			return used, ^uint64(6)
		}
		for {
			if used >= uint64(len(arguments)) {
				return used, ^uint64(6)
			}
			n := 4096 - (addressSlot & 4095)
			if remain := uint64(len(arguments)) - used; n > remain {
				n = remain
			}
			if call(p[0], 0, 1, addressSlot, uint64(uintptr(unsafe.Pointer(&arguments[used]))), n, 0) != 0 {
				return used, errFault
			}
			end := used + n
			for used < end && arguments[used] != 0 {
				used++
			}
			if used < end {
				used++
				break
			}
			if addressSlot > ^uint64(0)-n {
				return used, errFault
			}
			addressSlot += n
		}
	}
	return used, ^uint64(6)
}

func replaceProcess(p *[32]uint64) uint64 {
	if narrow(p, 8) != 0xffffff9c || narrow(p, 36) != 0 {
		return errUnsupported
	}
	va := call(p[0], 0, 18, 0, 0, 0, 0)
	if va == 0 || va&7 != 0 || va > ^uint64(4095) {
		return errUnsupported
	}
	w := (*residentWindow)(residentPtr(va))
	size := w.path(p, scalar(p, 12))
	if int64(size) < 0 {
		return size
	}
	if size == 0 {
		return ^uint64(1)
	}
	if size >= uint64(len(executable)) {
		return ^uint64(35)
	}
	for i := uint64(0); i < size; i++ {
		executable[i] = *(*byte)(residentPtr(w[2] + i))
	}
	if executable[0] != '/' {
		return errUnsupported
	}
	used, argc := vectorStrings(p, scalar(p, 20), 8, 256)
	if int64(argc) < 0 {
		return argc
	}
	if argc == 0 {
		return errInvalid
	}
	used, envc := vectorStrings(p, scalar(p, 28), used, 256-argc)
	if int64(envc) < 0 {
		return envc
	}
	for i := uint(0); i < 4; i++ {
		arguments[i] = byte(argc >> (8 * i))
		arguments[4+i] = byte(envc >> (8 * i))
	}
	return call(p[0], 0, 29, uint64(uintptr(unsafe.Pointer(&executable))), size, uint64(uintptr(unsafe.Pointer(&arguments))), used)
}
