// Package guest owns the boot partition's exclusive Linux view.
package guest

import "unsafe"

const (
	invalid = ^uint64(21)
	busy    = ^uint64(15)
	stale   = ^uint64(115)
	denied  = ^uint64(12)
	block   = 6
	net     = 19
	vfs     = 4
	persona = 16
)

type view struct {
	epoch, origin, owner, visible uint64
}

type page struct {
	header [32]uint64
	view   view
}

// The host initializes the private tail once and only system may enter.
// Each import carries the resource reference for this view generation.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	a, b, c, d := p.header[4], p.header[5], p.header[6], p.header[7]
	v := &p.view
	if op == 1 { // Create and attach the Linux environment atomically.
		if a == 0 || b != persona || c != 0 || d != 0 {
			return invalid
		}
		if v.owner != 0 {
			return busy
		}
		if v.epoch >= (1<<53)-1 {
			return ^uint64(74)
		}
		v.epoch++
		v.origin, v.owner = a, b
		return v.epoch
	}
	if a != v.epoch || b != v.origin || v.owner == 0 {
		return stale
	}
	switch op {
	case 2: // Import
		var target uint64
		switch c {
		case block:
			target = 5
		case net:
			target = 15
		case vfs:
			target = persona
		default:
			return denied
		}
		if d != a<<10|target<<5|c {
			return denied
		}
		if c == vfs && v.visible&(1<<block) == 0 {
			return denied
		}
		v.visible |= 1 << c
		return 0
	case 3: // Observe visibility for this owner.
		if c != v.owner || d != 0 {
			return denied
		}
		return v.visible
	case 4: // Revoke all imports and detach.
		if c != v.owner || d != 0 {
			return denied
		}
		v.origin, v.owner, v.visible = 0, 0, 0
		return 0
	}
	return invalid
}
