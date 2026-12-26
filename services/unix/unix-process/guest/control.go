package guest

import "unsafe"

// The migration gate is private to the platform. Both process slots already
// exist on B. Never manufacture a PID, deliver a signal twice, or overwrite
// the mask of the pool thread which has been running on B since stage 4.
func (s *namespace) control(p *[512]uint64) int64 {
	stage, mode := p[4], p[5]
	if stage != 4 && stage != 5 || mode != 1 && mode != 2 || p[2] == 0 || p[2]&7 != 0 || p[3] < 16384 {
		return -22
	}
	b := (*[2048]uint64)(*(*unsafe.Pointer)(unsafe.Pointer(&p[2])))
	if b[0] != 0x231434e47 || b[1] != stage {
		return -22
	}
	for id := uint64(2); id <= 3; id++ {
		t := &s.procs[id]
		if t.state != live || t.pid != id || t.ppid != id-1 || t.pending != 0 || t.changed {
			return -16
		}
		i := 8 + (id-2)*264
		if mode == 1 {
			b[i], b[i+1], b[i+2], b[i+3], b[i+4], b[i+5] = t.pid, t.ppid, t.uid, t.euid, t.gid, t.egid
		} else if b[i] != t.pid || b[i+1] != t.ppid || b[i+2] != t.uid || b[i+3] != t.euid || b[i+4] != t.gid || b[i+5] != t.egid {
			return -13
		}
		for sig := uint64(1); sig <= 64; sig++ {
			j := i + 8 + 4*(sig-1)
			a := &actions[id][sig]
			if mode == 1 {
				b[j], b[j+1], b[j+2], b[j+3] = a.handler, a.flags, a.restore, a.mask
			} else {
				if (sig == 9 || sig == 19) && b[j] != 0 || b[j+3]&unmaskable != 0 || b[j] >= 1<<47 || b[j+2] >= 1<<47 {
					return -22
				}
				if stage == 5 && (a.handler != b[j] || a.flags != b[j+1] || a.restore != b[j+2] || a.mask != b[j+3]) {
					return -116
				}
			}
		}
	}
	for tid := uint64(2); tid <= 5; tid++ {
		if stage == 5 && tid == 4 {
			continue
		}
		t := &signalThreads[tid]
		if t.owner != min(tid, 3) || t.taken || t.suspended || t.serial != 0 || t.pending != 0 {
			return -16
		}
		if mode == 1 {
			b[540+tid] = t.mask
		} else if b[540+tid]&unmaskable != 0 {
			return -22
		}
	}
	if mode == 2 {
		if stage == 4 {
			for id := uint64(2); id <= 3; id++ {
				for sig := uint64(1); sig <= 64; sig++ {
					j := 16 + (id-2)*264 + 4*(sig-1)
					actions[id][sig] = signalAction{b[j], b[j+1], b[j+2], b[j+3]}
				}
			}
		}
		for tid := uint64(2); tid <= 5; tid++ {
			if stage != 5 || tid != 4 {
				signalThreads[tid].mask = b[540+tid]
			}
		}
	}
	return 0
}
