// Package guest matches the kernel's validated transport identities against
// the resident driver apertures. No data request passes through this package.
package guest

import "unsafe"

const (
	blockVA      = 0xffffffffe1000000
	armNetVA     = 0xffffffffe1000200
	rvNetVA      = 0xffffffffe1800000
	modernVirtio = 2<<32 | 0x74726976
	noDevice     = ^uint64(18)
	stale        = ^uint64(115)
	busy         = ^uint64(15)
)

type page struct {
	header              [32]uint64
	epoch, roles, bound uint64
}

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	a, b, c, d := p.header[4], p.header[5], p.header[6], p.header[7]
	if op == 1 { // Register the product's driver candidates.
		if p.roles != 0 {
			return busy
		}
		if a <= p.epoch {
			return stale
		}
		if b != 1<<6|1<<19 || (p.header[1] != 62 && p.header[1] != 183 && p.header[1] != 243 && p.header[1] != 258) {
			return noDevice
		}
		p.epoch, p.roles = a, b
		return 0
	}
	if a != p.epoch || p.roles == 0 {
		return stale
	}
	switch op {
	case 2: // Discover, probe and bind one exclusive transport.
		if c != modernVirtio {
			return noDevice
		}
		var role uint64
		switch {
		case b == blockVA && d == 2:
			role = 6
		case d == 1 && ((p.header[1] == 183 && b == armNetVA) || ((p.header[1] == 62 || p.header[1] == 243 || p.header[1] == 258) && b == rvNetVA)):
			role = 19
		default:
			return noDevice
		}
		if p.bound&(1<<role) != 0 {
			return busy
		}
		p.bound |= 1 << role
		return role
	case 3: // Called after the host has reset DMA for all started drivers.
		p.bound, p.roles = 0, 0
		return 0
	case 4:
		return p.bound
	}
	return ^uint64(21)
}
