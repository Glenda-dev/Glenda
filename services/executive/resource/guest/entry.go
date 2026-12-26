// Package guest holds boot sessions, independent of local handle numbering.
package guest

import "unsafe"

const (
	invalid   = ^uint64(21)
	stale     = ^uint64(115)
	denied    = ^uint64(12)
	busy      = ^uint64(15)
	prepared  = 1
	installed = 2
	closed    = 3
)

// Each caller has two state bits per provider. The method policy is
// immutable for a generation and need not be copied into each record.

type page struct {
	header        [32]uint64
	epoch, origin uint64
	grants        [25]uint64
}

func through(last uint64) uint64 { return (2 << last) - 2 }

// Each pair names a single directed edge. Only the recipient may obtain
// this set of methods. A target is the consumer, not the provider.
func policy(provider, target uint64) uint64 {
	switch provider<<8 | target {
	case 12<<8 | 16:
		return through(5) // wait
	case 9<<8 | 12:
		return 1 << 21 // descriptor readiness
	case 21<<8 | 12:
		return through(5) // event arbitration
	case 14<<8 | 12:
		return through(4) // timers
	case 7<<8 | 10:
		return 1<<2 | 1<<3 | 1<<4 // console transport
	case 24<<8 | 9:
		return through(4) // dynamic views
	case 8<<8 | 24:
		return 1<<18 | 1<<26 // authorized process snapshot and comm
	case 13<<8 | 24:
		return 1 << 14 // network statistics
	case 3<<8 | 4:
		return through(20) // VFS -> ext4
	case 4<<8 | 16:
		return 1<<3 | 1<<19 // persona -> VFS
	case 6<<8 | 5:
		return 1<<4 | 1<<5 | 1<<6 // storage -> block
	case 19<<8 | 15:
		return 1<<1 | 1<<2 | 1<<3 | 1<<5 // network -> link
	case 1<<8 | 16:
		return 1 << 1 // execution
	case 8<<8 | 16:
		return through(19) | 1<<22 | 1<<23 | 1<<24 | 1<<25 | 1<<27 // process and Linux persona metadata
	case 9<<8 | 16: // unix-files
		return through(62)
	case 10<<8 | 16:
		return 1<<5 | 1<<15 // terminal
	case 13<<8 | 16:
		return through(20) | 1<<23 // sockets
	case 4<<8 | 9:
		return through(17)&^through(1) | through(23)&^through(19) // VFS
	case 8<<8 | 9:
		return 1<<17 | 1<<18 | 1<<20 | 1<<21 // snapshots, SIGIO and signalfd
	case 10<<8 | 9:
		return through(14)&^(1<<5) | 1<<16 // terminal, including controlling tty hangup
	case 11<<8 | 9:
		return through(10) // pipes and FIFO rendezvous
	case 13<<8 | 9:
		return 1<<2 | 1<<5 | 1<<6 | 1<<7 | 1<<10 | 1<<14 | 1<<18 | 1<<21 | 1<<22 // sockets
	case 15<<8 | 13:
		return through(18) // network
	}
	return 0
}

// References identify sessions, independent of local handle numbering.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	a, b, c, d := p.header[4], p.header[5], p.header[6], p.header[7]
	if op == 1 {
		if p.origin != 0 {
			return busy
		}
		if a <= p.epoch || a >= 1<<53 || b == 0 {
			return stale
		}
		p.epoch, p.origin = a, b
		return 0
	}
	if a != p.epoch || b == 0 || b != p.origin {
		return stale
	}
	if op == 6 { // Revoke the complete authority source.
		for i := 0; i < len(p.grants); i++ {
			p.grants[i] = 0
		}
		p.origin = 0
		return 0
	}
	provider := c & 31
	if d >= uint64(len(p.grants)) || c != a<<10|d<<5|provider {
		return stale
	}
	methods := policy(provider, d)
	if methods == 0 {
		return denied
	}
	bits := &p.grants[d]
	shift := provider * 2
	state := (*bits >> shift) & 3
	switch op {
	case 2: // Prepare, including retries after a lost Install reply.
		if state == closed {
			return stale
		}
		if state == 0 {
			*bits |= prepared << shift
		}
		return c
	case 3: // Install
		if state != prepared && state != installed {
			return stale
		}
		*bits = (*bits &^ (3 << shift)) | installed<<shift
		return c
	case 4: // Query, including a lost confirmation.
		if state != installed {
			return stale
		}
		return methods
	case 5: // Close is terminal for this generation.
		if state == 0 {
			return stale
		}
		*bits |= closed << shift
		return 0
	}
	return invalid
}
