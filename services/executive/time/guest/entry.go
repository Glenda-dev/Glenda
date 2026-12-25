// Package guest owns monotonic deadlines. Hardware interrupts remain in core.
package guest

import "unsafe"

type timer struct {
	generation, deadline, period uint64
}

var timers [65]timer

func (t *timer) expire(now uint64) int64 {
	if now < t.deadline {
		return 0
	}
	if t.period == 0 {
		t.deadline = 0
		return 1
	}
	// Advance from the original time base, even after multiple missed ticks.
	missed := (now-t.deadline)/t.period + 1
	if missed > (^uint64(0)-t.deadline)/t.period {
		t.deadline = 0
	} else {
		t.deadline += missed * t.period
	}
	if missed > 1<<63-1 {
		return 1<<63 - 1
	}
	return int64(missed)
}

func readClock(p *[512]uint64, clock, value, mode uint64) int64 {
	// Optional conversion to a one-shot monotonic deadline. Mode 1
	// is relative. Mode 2 converts an absolute realtime timestamp.
	if mode != 0 {
		if mode == 2 && clock == 0 {
			wall := int64(call(p[0], 0, 12, 0, 0, 0, 0))
			if wall < 0 {
				return wall
			}
			if value <= uint64(wall) {
				p[8] = 0
				return 0
			}
			value -= uint64(wall)
		} else if mode != 1 || clock != 1 {
			return -22
		}
		now := int64(call(p[0], 0, 7, 0, 0, 0, 0))
		if now < 0 {
			return now
		}
		if value > ^uint64(0)-uint64(now) {
			return -75
		}
		p[8] = uint64(now) + value
		return 0
	}
	switch clock {
	case 0:
		return int64(call(p[0], 0, 12, 0, 0, 0, 0))
	case 1, 7:
		return int64(call(p[0], 0, 7, 0, 0, 0, 0))
	}
	return -22
}

func dispatch(op uint64, p *[512]uint64) int64 {
	slot, generation, deadline, period := p[4], p[5], p[6], p[7]
	if op == 1 {
		return readClock(p, slot, generation, deadline)
	}
	if slot == 0 || slot >= uint64(len(timers)) || generation == 0 {
		return -22
	}
	t := &timers[slot]
	if op == 2 {
		if deadline == 0 {
			return -22
		}
		if generation <= t.generation {
			return -116
		}
		if t.deadline != 0 {
			return -16
		}
		*t = timer{generation, deadline, period}
		return 0
	}
	if generation != t.generation || t.deadline == 0 {
		return -116
	}
	switch op {
	case 3:
		t.deadline = 0
		return 0
	case 4:
		now := int64(call(p[0], 0, 7, 0, 0, 0, 0))
		if now < 0 {
			return now
		}
		result := t.expire(uint64(now))
		p[8] = t.deadline
		return result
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
