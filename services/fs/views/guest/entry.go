// Package guest renders short-lived snapshots in the caller's exclusive loan.
package guest

import "unsafe"

const (
	noEntry  = ^uint64(1)
	ioError  = ^uint64(4)
	fault    = ^uint64(13)
	invalid  = ^uint64(21)
	readOnly = ^uint64(29)
)

type page [512]uint64
type buffer [4 << 20]byte

func address(a uint64) unsafe.Pointer { return *(*unsafe.Pointer)(unsafe.Pointer(&a)) }
func (p *page) data() *buffer         { return (*buffer)(address(p[2])) }

// Entry accepts a node ID, read offset, byte limit and input length.
// The second page holds a bind path or task name during formatting.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*page)(address(arg))
	if p[0] == 0 || p[2] == 0 || p[3] < 8192 || p[3] > 4<<20 || p[2] > ^uint64(0)-p[3] {
		return fault
	}
	if p[21] == 0 || p[21] > 64 {
		return invalid
	}
	node, off, count, length := p[4], p[5], p[6], p[7]
	switch op {
	case viewsLabel:
		return p.label(node, off, count)
	case viewsWrite:
		if off > p[3] {
			return fault
		}
		return p.writeReport(node, off)
	case viewsMounts, viewsRead:
	default:
		return ^uint64(37)
	}
	if count > p[3] {
		return fault
	}
	base, slot := node&0x10000ffff, node>>16&255
	if node != base|slot<<16 || slot > 64 {
		return invalid
	}
	mount := base == procTaskMounts || base == procTaskInfo
	hasName := base == procStatus || base == procTaskStat || base == procTaskComm
	task := mount || hasName || base == procTaskCmd || base == procTaskEnv
	if mount != (op == viewsMounts) || task != (slot != 0) || (!task && length != 0) {
		return invalid
	}
	if base == procCPU || base == procStat || base == sysOnline {
		return p.cpuReport(base, off, count)
	}
	var n, state uint64
	// Nested process calls replace words 7..18, including input metadata.
	flags, pid := p[17], p[18]
	if task {
		state = call(p[0], 8, 18, slot, 0, 0, 0)
		if state == ^uint64(2) {
			return noEntry
		}
		if int64(state) < 0 {
			return state
		}
		if state < 1 || state > 3 || p[8] == 0 {
			return ioError
		}
		if p[8] != pid {
			return noEntry
		}
		if hasName && p[17]&2 != 0 {
			// Ordinary exec names need no extra call. Revalidate the PID for
			// renamed threads and preserve the rest of the process snapshot.
			var saved [11]uint64
			for i := 0; i < len(saved); i++ {
				saved[i] = p[8+i]
			}
			rc := call(p[0], 8, 26, slot, pid, 0, 0)
			if rc == ^uint64(2) {
				return noEntry
			}
			if rc != 0 {
				return ioError
			}
			b := p.data()
			for length = 0; length < 15; length++ {
				ch := byte(p[8+length/8] >> ((length % 8) * 8))
				if ch == 0 {
					break
				}
				b[4096+length] = ch
			}
			for i := 0; i < len(saved); i++ {
				p[8+i] = saved[i]
			}
		}
	}
	if mount {
		// A nested tmpfs record requires both its own present bit and /run.
		lock := flags >> (5 * lockMount)
		if length >= 4096 || flags>>(5*mountCount) != 0 || lock != 0 && (lock&16 == 0 || flags&(16<<(5*runMount)) == 0) {
			return invalid
		}
		n = p.mounts(base == procTaskInfo, length, flags)
	} else {
		n = p.status(base, state, length)
	}
	if int64(n) < 0 {
		return n
	}
	if off >= n {
		return 0
	}
	if count > n-off {
		count = n - off
	}
	if off != 0 {
		b := p.data()
		for i := uint64(0); i < count; i++ {
			b[i] = b[off+i]
		}
	}
	return count
}
