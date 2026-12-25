// Package guest transports raw UART bytes. Session establishment and
// hangup are host-only. The sole data client is the terminal service.
package guest

import "unsafe"

const (
	busy     = ^uint64(15)
	stale    = ^uint64(115)
	fault    = ^uint64(13)
	invalid  = ^uint64(21)
	ioError  = ^uint64(4)
	maxBatch = 4096
	maxLoan  = 4 << 20
)

type page struct {
	h           [32]uint64
	epoch, open uint64
}

// Methods 1 and 5 take the boot epoch. Method 2 reads 1..7 bytes
// without touching the loan, with actual count in the most significant
// byte and little-endian data below it. Method 3 writes (offset, count)
// from the synchronous loan. Method 4 writes (packed bytes, count).
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*page)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	g, a, b := p.h[0], p.h[4], p.h[5]
	if g == 0 {
		return fault
	}
	if p.h[6] != 0 || p.h[7] != 0 {
		return invalid
	}
	switch op {
	case 1:
		if b != 0 || a <= p.epoch {
			return stale
		}
		if p.open != 0 {
			return busy
		}
		p.epoch, p.open = a, 1
		return 0
	case 5:
		if b != 0 || a != p.epoch || a == 0 {
			return stale
		}
		p.open = 0
		return 0
	}
	if p.open == 0 {
		return ioError
	}
	switch op {
	case 2:
		if a == 0 || a > 7 || b != 0 {
			return invalid
		}
		r := call(g, 0, 8, a, 0, 0, 0)
		if int64(r) < 0 {
			return r
		}
		count := r >> 56
		if count == 0 || count > a || (r&((1<<56)-1))>>(8*count) != 0 {
			return ioError
		}
		return r
	case 3:
		base, size := p.h[2], p.h[3]
		if base == 0 || size > maxLoan || base > ^uint64(0)-size || b == 0 || b > maxBatch || a > size || b > size-a {
			return fault
		}
	case 4:
		if b == 0 || b > 7 || a>>(8*b) != 0 {
			return invalid
		}
	default:
		return invalid
	}
	r := call(g, 0, 9, a, b, op-3, 0)
	if int64(r) < 0 {
		return r
	}
	if r == 0 || r > b {
		return ioError
	}
	return r
}
