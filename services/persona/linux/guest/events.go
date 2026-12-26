//go:build glendaguest

package guest

func (p *page) epollWait(t *task, fd, ptr, count, millis, mask, size uint64) int64 {
	if int32(count) <= 0 || uint32(count) > 0x7fffffff/16 {
		return -22
	}
	if mask != 0 && !t.hasMask {
		if size != 8 {
			return -22
		}
		if p.copyin(mask, 0, 8) < 0 {
			return -14
		}
		t.savedMask = t.sigmask
		t.hasMask = true
		t.sigmask = p.word(0) &^ ((1 << 8) | (1 << 18))
	}
	r := p.scanEvents(t, fd, ptr, uint64(uint32(count)), int32(millis))
	if !t.blocked {
		t.restoreMask()
	}
	return r
}

func (p *page) scanEvents(t *task, fd, ptr, count uint64, millis int32) int64 {
	if rc := p.refreshRings(); rc < 0 {
		return rc
	}
	if millis > 0 && t.deadline == 0 {
		t.deadline = p.now() + uint64(millis)*1000000
	}
	if rc := p.cancelWait(); rc < 0 {
		return rc
	}
	// epoll itself is a pollable descriptor. Wait on it as a single
	// generation-checked interest, then rescan the set on resumption.
	for {
		n := p.files(37, fd, count, 0, 0)
		if n > 0 {
			size := uint64(n) * 16
			if p[1] == 62 {
				p.x86PackEvents(uint64(n))
				size = uint64(n) * 12
			}
			if p.copyout(ptr, 0, size) < 0 {
				return -14
			}
		}
		if n != 0 || millis == 0 || t.deadline != 0 && p.now() >= t.deadline {
			return n
		}
		if rc := p.beginWait(t, 0); rc < 0 {
			return rc
		}
		ready := p.call(12, 5, registrations[p[21]], fd, 1, 0)
		if ready <= 0 {
			return p.finishWait(t, ready)
		}
		if rc := p.cancelWait(); rc < 0 {
			return rc
		}
	}
}
