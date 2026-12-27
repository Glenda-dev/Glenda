package guest

// Mode 0 queries the best nice value using Linux's positive 20-nice
// encoding. Mode 1 sets with normal ownership and RLIMIT_NICE checks.
// Only the persona may request mode 2, with effective CAP_SYS_NICE.
func (s *namespace) priority(t *process, mode, which, who, value uint64) int64 {
	if mode > 2 || which > 2 || mode == 2 && t.euid != 0 || value>>32 > 40 {
		return -22
	}
	if who == 0 {
		switch which {
		case 0:
			who = t.pid
		case 1:
			who = t.pgid
		case 2:
			who = t.uid
		}
	}
	nice := int32(value)
	if nice < -20 {
		nice = -20
	} else if nice > 19 {
		nice = 19
	}
	var best, failure int64
	for i := 1; i < len(s.procs); i++ {
		v := &s.procs[i]
		if v.state == none || which == 0 && v.pid != who || which == 1 && v.pgid != who || which == 2 && v.uid != who {
			continue
		}
		if mode != 0 {
			if mode != 2 && t.euid != v.uid && t.euid != v.euid {
				failure = -1
				continue
			}
			if mode != 2 && nice < v.nice && uint64(20-nice) > value>>32 {
				failure = -13
				continue
			}
			if v.nice != nice {
				if v.state == live && (v.nice == 0) != (nice == 0) {
					s.masks.valid = false
				}
				v.nice, v.credit = nice, 0
			}
		}
		if score := int64(20 - v.nice); score > best {
			best = score
		}
		if which == 0 {
			break
		}
	}
	if failure != 0 {
		return failure
	}
	if best == 0 {
		return -3
	}
	if mode != 0 {
		return 0
	}
	return best
}

// Use smooth weighted round robin on actual runnable slots. Increasing
// nice by one reduces the share to about 4/5 of its previous value.
func weight(n int32) int64 {
	w := int64(1024)
	for ; n < 0; n++ {
		w = (5*w + 2) / 4
	}
	for ; n > 0; n-- {
		w = (4*w + 2) / 5
	}
	return w
}

func (s *namespace) weighted(current, mask uint64) int64 {
	var chosen uint64
	var total int64
	for j := uint64(0); j < 64; j++ {
		slot := (current+j)&63 + 1
		if mask&(uint64(1)<<(slot-1)) == 0 {
			continue
		}
		v := &s.procs[slot]
		if v.state != live {
			return -3
		}
		w := weight(v.nice)
		v.credit += w
		total += w
		if chosen == 0 || v.credit > s.procs[chosen].credit {
			chosen = slot
		}
	}
	if chosen == 0 {
		return -22
	}
	s.procs[chosen].credit -= total
	return int64(chosen)
}
