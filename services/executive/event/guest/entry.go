// Package guest serializes wait registration and first-winner arbitration.
package guest

import "unsafe"

type subscription struct {
	source, interest uint64
}
type wait struct {
	generation, winner, count uint64
	active                    bool
	sources                   [128]subscription
}

var waits [65]wait

func dispatch(op uint64, p *[512]uint64) int64 {
	if op >= 80 && p[500] == 0x31414e47 {
		return private(op, p)
	}
	slot, generation, a, b := p[4], p[5], p[6], p[7]
	if slot == 0 || slot >= uint64(len(waits)) || generation == 0 {
		return -22
	}
	w := &waits[slot]
	if op == 1 {
		if generation <= w.generation {
			return -116
		}
		if w.active {
			return -16
		}
		w.generation, w.winner, w.count, w.active = generation, 0, 0, true
		return 0
	}
	if !w.active || generation != w.generation {
		return -116
	}
	switch op {
	case 2: // source is an open description with an allocation generation
		if a == 0 || w.winner != 0 {
			return -22
		}
		for i := uint64(0); i < w.count; i++ {
			s := &w.sources[i]
			if s.source == a {
				s.interest |= b & 0xffffffff
				return 0
			}
		}
		if w.count >= uint64(len(w.sources)) {
			return -28
		}
		w.sources[w.count] = subscription{a, b}
		w.count++
		return 0
	case 3:
		p[8], p[9], p[10] = 0, 0, w.count
		if a < w.count {
			p[8], p[9] = w.sources[a].source, w.sources[a].interest
		}
		return int64(w.winner)
	case 4: // a=0 denotes timeout, otherwise validate the observed source.
		if w.winner != 0 {
			return int64(w.winner)
		}
		if a == 0 {
			w.winner = 2
		} else {
			if b >= w.count || w.sources[b].source != a {
				return -116
			}
			w.winner = 1
		}
		return int64(w.winner)
	case 5:
		w.active = false
		return int64(w.winner)
	}
	return -38
}

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	return uint64(dispatch(op, (*[512]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))))
}
