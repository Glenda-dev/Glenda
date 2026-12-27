// Package guest supervises the resident boot path. Only the host enters
// this service, after validating and staging the approved module set.
package guest

import "unsafe"

const (
	partition = 22
	domain    = 20
	resource  = 23
	device    = 18
	persona   = 16
	vfs       = 4
	block     = 6
	net       = 19
	waitRoles = 1<<12 | 1<<14 | 1<<21
	drivers   = 1<<block | 1<<net
	required  = 1<<1 | 1<<2 | 1<<3 | 1<<4 | 1<<5 | 1<<6 | 1<<7 | 1<<8 | 1<<9 | 1<<10 | 1<<11 | 1<<13 | 1<<15 | 1<<16 | 1<<17 | 1<<18 | 1<<19 | 1<<20 | 1<<22 | 1<<23 | 1<<24
	arena     = 544 << 20
	invalid   = ^uint64(21)
	stale     = ^uint64(115)
	busy      = ^uint64(15)
	denied    = ^uint64(12)
)

type page struct {
	header                                         [32]uint64
	epoch, origin, started, ready, stopping, waits uint64
	volume                                         uint64
	_                                              [25]uint64
	count                                          uint64 // word 64
	edges                                          [24]edge
}

func (p *page) request(h, op, b, c, d uint64) uint64 {
	return call(p.header[0], h, op, p.epoch, b, c, d)
}

// The host closes admission and drains DMA first. A failed step
// leaves its predecessors charged and permits a subsequent Stop to retry.
func (p *page) stop() uint64 {
	p.ready, p.stopping = 0, 1
	if p.started >= 4 {
		if r := p.request(device, 3, 0, 0, 0); r != 0 {
			return r
		}
		p.started--
	}
	if p.started >= 3 {
		if r := p.request(resource, 6, p.origin, 0, 0); r != 0 {
			return r
		}
		p.started--
	}
	if p.started >= 2 {
		if r := p.request(domain, 4, 0, 0, 0); r != 0 {
			return r
		}
		p.started--
	}
	if r := p.request(partition, 4, p.origin, persona, 0); r != 0 {
		return r
	}
	p.origin, p.started, p.stopping = 0, 0, 0
	return 0
}

func (p *page) start(roles, ram, hz, origin uint64) uint64 {
	if p.started != 0 {
		return busy
	}
	if roles&waitRoles != 0 && roles&waitRoles != waitRoles {
		return invalid
	}
	if roles&required != required || roles & ^uint64(0x1fffffe) != 0 || hz == 0 || origin == 0 {
		return invalid
	}
	// Legacy hosts leave these words zero. Expanded layouts charge the
	// volume, 320 MiB of fixed reservations and 512 MiB..8 GiB of frames.
	charge, volume := p.header[28], p.header[29]
	if charge == 0 && volume == 0 {
		charge, volume = arena, 256<<20
	}
	switch {
	case volume == 256<<20:
		if charge != arena {
			return invalid
		}
	case volume >= 512<<20 && volume <= 8<<30 && volume%(256<<20) == 0:
		fixed := volume + (320 << 20)
		if charge < fixed+(512<<20) || charge > fixed+(8<<30) || charge%(2<<20) != 0 {
			return invalid
		}
	default:
		return invalid
	}
	var n uint64
	for m := roles; m != 0; m &= m - 1 {
		n++
	}
	epoch := call(p.header[0], partition, 1, origin, persona, 0, 0)
	if int64(epoch) <= 0 {
		return denied
	}
	p.epoch, p.origin, p.started, p.volume = epoch, origin, 1, volume
	r := p.request(domain, 1, ram, hz, n)
	if r == 0 {
		p.started = 2
		r = p.request(domain, 2, charge, hz, 2<<32|n)
	}
	if r == 0 {
		r = p.request(domain, 3, 0, 0, 0)
	}
	if r == 0 {
		r = p.request(resource, 1, origin, 0, 0)
	}
	if r == 0 {
		p.started = 3
		r = p.request(device, 1, roles&drivers, 0, 0)
	}
	if r != 0 {
		if cleanup := p.stop(); cleanup != 0 {
			return cleanup
		}
		return r
	}
	p.started = 4
	p.waits = roles & waitRoles
	// Mirror the bootstrap supervisor authority installed by the host.
	p.emit(17, device, 0x1e)
	p.emit(17, domain, 0x3e)
	p.emit(17, partition, 0x1e)
	p.emit(17, resource, 0x7e)
	if p.grant(4, 3) != 0 {
		p.count = 0
		if cleanup := p.stop(); cleanup != 0 {
			return cleanup
		}
		return denied
	}
	return epoch
}

type edge struct{ caller, callee, methods uint64 }

func (p *page) emit(caller, callee, methods uint64) {
	e := &p.edges[p.count]
	e.caller, e.callee, e.methods = caller, callee, methods
	p.count++
}

func (p *page) grant(target, provider uint64) uint64 {
	ref := p.epoch<<10 | target<<5 | provider
	if p.request(resource, 2, p.origin, ref, target) != ref {
		return denied
	}
	if p.request(resource, 3, p.origin, ref, target) != ref {
		return denied
	}
	methods := p.request(resource, 4, p.origin, ref, target)
	if int64(methods) <= 0 {
		return denied
	}
	if provider == block || provider == net || provider == vfs && target == persona {
		if r := p.request(partition, 2, p.origin, provider, ref); r != 0 {
			p.request(resource, 5, p.origin, ref, target)
			return r
		}
	}
	p.emit(target, provider, methods)
	return 0
}

func (p *page) publish() uint64 {
	if p.waits != 0 && (p.grant(12, 9) != 0 || p.grant(12, 21) != 0 || p.grant(12, 14) != 0 || p.grant(persona, 12) != 0) {
		p.count = 0
		return denied
	}
	if p.grant(9, 24) != 0 || p.grant(24, 8) != 0 || p.grant(24, 13) != 0 ||
		p.grant(10, 7) != 0 ||
		p.grant(persona, 1) != 0 ||
		p.grant(persona, 8) != 0 ||
		p.grant(persona, 9) != 0 ||
		p.grant(persona, 10) != 0 ||
		p.grant(persona, 13) != 0 ||
		p.grant(9, 4) != 0 ||
		p.grant(9, 8) != 0 ||
		p.grant(9, 10) != 0 ||
		p.grant(9, 11) != 0 ||
		p.grant(9, 13) != 0 ||
		p.grant(13, 15) != 0 ||
		p.grant(persona, vfs) != 0 {
		p.count = 0
		return denied
	}
	p.ready = 1
	return 0
}

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	p.count = 0
	if p.header[0] == 0 {
		return denied
	}
	// Nested replies overwrite word 7. Capture every input before calling out.
	a, b, c, d := p.header[4], p.header[5], p.header[6], p.header[7]
	if op == 1 {
		return p.start(a, b, c, d)
	}
	if a != p.epoch || p.started == 0 {
		return stale
	}
	if op == 4 {
		return p.stop()
	}
	if p.started != 4 || p.stopping != 0 {
		return busy
	}
	switch op {
	case 2:
		if p.ready != 0 {
			return busy
		}
		role := p.request(device, 2, b, c, d)
		var result uint64
		switch role {
		case block:
			result = p.grant(5, block)
		case net:
			result = p.grant(15, net)
		default:
			if int64(role) < 0 {
				return role
			}
			return denied
		}
		if result != 0 {
			return result
		}
		return role
	case 3:
		if p.ready != 0 {
			return busy
		}
		if b != p.volume || c != 2 || d != 0 {
			return invalid
		}
		if p.request(device, 4, 0, 0, 0) != drivers || p.request(partition, 3, p.origin, persona, 0) != drivers {
			return denied
		}
		return p.publish()
	case 5:
		return p.ready
	}
	return invalid
}
