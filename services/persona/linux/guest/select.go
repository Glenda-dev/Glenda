//go:build glendaguest

package guest

// The raw pselect6 ABI carries a pointer and length in its sixth argument.
// Retain the temporary mask and leave user sets untouched across a blocked retry.
func (p *page) select6(t *task, count, read, write, except, timeout, arg uint64) int64 {
	if count > 1024 {
		return -22
	}
	if r := p.timeout(t, timeout); r < 0 {
		return r
	}
	if arg != 0 && !t.hasMask {
		if p.copyin(arg, 0, 16) < 0 {
			return -14
		}
		mask, size := p.word(0), p.word(8)
		if mask != 0 {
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
	}
	r := p.beginWait(t, 0)
	if r == 0 {
		r = p.selectSets(t, count, read, write, except)
	}
	if !t.blocked {
		p.cancelWait()
		t.restoreMask()
		if timeout != 0 && r >= 0 {
			p.remaining(t, timeout)
		}
	}
	return r
}

func (p *page) selectSets(t *task, count, read, write, except uint64) int64 {
	if rc := p.refreshRings(); rc < 0 {
		return rc
	}
	ptr := [3]uint64{read, write, except}
	events := [3]uint64{0x19, 0xc, 2}
	var sets [3][16]uint64
	words := (count + 63) / 64
	for i := 0; i < 3; i++ {
		if ptr[i] != 0 && words != 0 {
			if p.copyin(ptr[i], 0, 8*words) < 0 {
				return -14
			}
			for j := uint64(0); j < words; j++ {
				sets[i][j] = p.word(j * 8)
			}
			if count%64 != 0 {
				sets[i][words-1] &= (uint64(1) << (count % 64)) - 1
			}
		}
	}
	ready := int64(0)
	for fd := uint64(0); fd < count; fd++ {
		j, bit := fd/64, uint64(1)<<(fd%64)
		mask := uint64(0)
		for i := 0; i < 3; i++ {
			if sets[i][j]&bit != 0 {
				mask |= events[i]
			}
		}
		if mask == 0 {
			continue
		}
		result := p.call(12, 5, registrations[p[21]], fd, mask, 1)
		if result < 0 {
			return result
		}
		for i := 0; i < 3; i++ {
			if sets[i][j]&bit != 0 {
				if uint64(result)&events[i] != 0 {
					ready++
				} else {
					sets[i][j] &^= bit
				}
			}
		}
	}
	if rc := p.finishWait(t, ready); rc < 0 {
		return rc
	}
	for i := 0; i < 3; i++ {
		if ptr[i] != 0 && words != 0 {
			for j := uint64(0); j < words; j++ {
				p.set(j*8, sets[i][j])
			}
			if p.copyout(ptr[i], 0, words*8) < 0 {
				return -14
			}
		}
	}
	return ready
}
