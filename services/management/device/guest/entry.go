// Package guest binds validated bus providers to approved driver candidates.
// Only discovery and lifecycle events enter the registry. The driver handles
// its own data path using a generation-scoped resource view from the host.
package guest

import "unsafe"

const (
	noDevice = ^uint64(18)
	stale    = ^uint64(115)
	busy     = ^uint64(15)
)

// The host proposes a counted catalogue at words 64..127. Each
// row encodes a role in 0..5, buses in 8..9, product priority in 16..23, ID in
// bits 32..47. Runtime claims are separate from driver personalities and
// never contain a pointer or bus address.
type page struct {
	header              [32]uint64
	epoch, roles, bound uint64
	reserved            [29]uint64
	rows                [64]uint64
	owner               [64]uint64
	catalog             [64]uint64
}

func (p *page) publish(epoch, roles uint64) uint64 {
	if p.roles != 0 {
		return busy
	}
	if epoch <= p.epoch {
		return stale
	}
	count := p.rows[0]
	if count == 0 || count >= 64 {
		return noDevice
	}
	var accepted uint64
	for i := uint64(1); i <= count; i++ {
		row := p.rows[i]
		role := row & 63
		if role == 0 || row & ^uint64(0xffff00ff033f) != 0 || row&0x300 == 0 ||
			row>>32 == 0 || accepted&(1<<role) != 0 {
			return noDevice
		}
		accepted |= 1 << role
	}
	if accepted != roles {
		return noDevice
	}
	// A stale or busy publish may have overwritten the proposal area.
	// Bind and teardown only consult this accepted snapshot.
	for i := uint64(0); i <= count; i++ {
		p.catalog[i] = p.rows[i]
	}
	p.epoch, p.roles = epoch, roles
	return 0
}

func (p *page) bind(instance, identity, id uint64) uint64 {
	transport := identity & 0xffffffff
	if instance == 0 || identity>>32 != 2 || (transport != 1 && transport != 2) ||
		id == 0 || id > 0xffff {
		return noDevice
	}
	// Probe is side-effect free. Only an explicit product priority
	// may break a tie, even if one candidate supports fewer transports.
	var best, score, ties, claimed uint64
	for i := uint64(1); i <= p.catalog[0]; i++ {
		row := p.catalog[i]
		role := row & 63
		if p.owner[role] == instance {
			return busy
		}
		buses := row >> 8 & 3
		if row>>32 != id || buses&transport == 0 {
			continue
		}
		if p.owner[role] != 0 {
			claimed = 1
			continue
		}
		rank := 1 + (row >> 16 & 255)
		if rank > score {
			best, score, ties = role, rank, 0
		} else if rank == score {
			ties = 1
		}
	}
	if best == 0 && claimed != 0 || ties != 0 {
		return busy
	}
	if best == 0 {
		return noDevice
	}
	p.owner[best] = instance
	p.bound |= 1 << best
	return best
}

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	a, b, c, d := p.header[4], p.header[5], p.header[6], p.header[7]
	if op == 1 {
		return p.publish(a, b)
	}
	if a != p.epoch || p.roles == 0 {
		return stale
	}
	switch op {
	case 2:
		return p.bind(b, c, d)
	case 3: // The supervisor has already drained DMA and reset all drivers.
		for i := uint64(1); i <= p.catalog[0]; i++ {
			p.owner[p.catalog[i]&63] = 0
		}
		p.bound, p.roles = 0, 0
		return 0
	case 4:
		return p.bound
	}
	return ^uint64(21)
}
