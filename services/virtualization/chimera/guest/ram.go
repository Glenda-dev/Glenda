package guest

import "unsafe"

// This private transfer buffer is distinct from device staging. Provider
// calls receive only the stopped VM's GPA and one bounded byte range.
var bounce [992]byte

func (m *vm) access(addr uint64, b []byte, write bool) bool {
	if m.fault {
		return false
	}
	n := uint64(len(b))
	if n == 0 || !inRAM(addr, n) {
		m.fault = true
		return false
	}
	if !m.indirect {
		if write {
			copy(m.mem(addr, n), b)
		} else {
			copy(b, m.mem(addr, n))
		}
		return true
	}
	op := uint64(8)
	if write {
		op = 9
	}
	for len(b) > 0 {
		step := min(uint64(len(b)), uint64(len(bounce)), 4096-addr%4096)
		if write {
			copy(bounce[:step], b[:step])
		}
		rc := call(m.gate, 0, op, uint64(uintptr(unsafe.Pointer(&bounce[0]))), step, addr, 0)
		if rc == ^uint64(5) && m.loans {
			m.stale = true
			return false
		}
		if rc != step {
			m.fault = true
			return false
		}
		if !write {
			copy(b[:step], bounce[:step])
		}
		if write {
			m.copied += step
		}
		addr += step
		b = b[step:]
	}

	return true
}

func (m *vm) load16(addr uint64) uint16 {
	b := scratch.index[:]
	if !m.access(addr, b[:], false) {
		return 0
	}
	return le16(b[:])
}
func (m *vm) complete(used, slot uint64, index uint16, entry uint64) bool {
	b := scratch.completion[:]
	store64(b[:], entry)
	if !m.access(used+4+8*slot, b[:], true) {
		return false
	}
	b[0], b[1] = byte(index), byte(index>>8)
	return m.access(used+2, b[:2], true)
}

// The serialized monitor owns this storage. Keeping the temporary windows
// resident avoids allocations at LLGo call boundaries.
var scratch struct {
	index          [2]byte
	completion     [8]byte
	event          [64]byte
	header, desc   [16]byte
	status         [1]byte
	control        [32]byte
	command, reply [64]byte
	avail          [4 + 2*khDepth]byte
}
