// Package guest accounts for the single resident arena and its local budgets.
package guest

import "unsafe"

const (
	invalid = ^uint64(21)
	busy    = ^uint64(15)
	stale   = ^uint64(115)
	quota   = ^uint64(121)
)

type page struct {
	header                                      [32]uint64
	epoch, limitBytes, limitTicks, limitObjects uint64
	bytes, ticks, objects, devices, committed   uint64
}

// One reservation per boot view. Object and device counts are packed as
// two u32. The CPU allocation is expressed in clock ticks per second.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	a, b, c, d := p.header[4], p.header[5], p.header[6], p.header[7]
	if op == 1 { // Install limits from the admitted physical lease.
		if a == 0 || b == 0 || c == 0 || d == 0 || d > 24 {
			return invalid
		}
		if p.limitBytes != 0 {
			return busy
		}
		if a <= p.epoch {
			return stale
		}
		p.epoch, p.limitBytes, p.limitTicks, p.limitObjects = a, b, c, d
		return 0
	}
	if a != p.epoch || p.limitBytes == 0 {
		return stale
	}
	switch op {
	case 2: // Reserve the local allocation. Identical retries are free.
		n, io := d&0xffffffff, d>>32
		if b == 0 || c == 0 || n == 0 || io == 0 {
			return invalid
		}
		if b > p.limitBytes || c > p.limitTicks || n > p.limitObjects || io > 2 {
			return quota
		}
		if p.bytes != 0 && (p.bytes != b || p.ticks != c || p.objects != n || p.devices != io) {
			return busy
		}
		p.bytes, p.ticks, p.objects, p.devices = b, c, n, io
		return 0
	case 3: // Commit
		if p.bytes == 0 {
			return invalid
		}
		p.committed = 1
		return 0
	case 4: // Release only after provider teardown or startup rollback.
		p.bytes, p.ticks, p.objects, p.devices, p.committed = 0, 0, 0, 0, 0
		p.limitBytes, p.limitTicks, p.limitObjects = 0, 0, 0
		return 0
	case 5: // Usage snapshot
		p.header[8], p.header[9], p.header[10], p.header[11] = p.bytes, p.ticks, p.objects|p.devices<<32, p.committed
		return 0
	}
	return invalid
}
