//go:build glendaguest

package guest

// UnixProcess resolves a visible task at the time of the query. Numeric
// Linux PIDs are never used as indices into the resident task table.
func (p *page) visibleTask(pid int32) int64 {
	if pid < 0 {
		return -22
	}
	if pid == 0 {
		return int64(p[21])
	}
	return p.proc(17, uint64(pid), 0, 0, 0)
}

func (p *page) schedParam(pid int32, param uint64) int64 {
	if param == 0 {
		return -22
	}
	if slot := p.visibleTask(pid); slot < 0 {
		return slot
	}
	// All tasks use the ordinary time-sharing policy.
	p.set(0, 0)
	return p.copyout(param, 0, 4)
}

func (p *page) capget(header, data uint64) int64 {
	if p.copyin(header, 0, 4) < 0 {
		return -14
	}
	const current = 0x20080522
	size := uint64(24)
	switch uint32(p.word(0)) {
	case 0x19980330:
		size = 12
	case 0x20071026, current:
	default:
		p.set(0, current)
		if p.copyout(header, 0, 4) < 0 {
			return -14
		}
		if data != 0 {
			return -22
		}
	}
	if data == 0 {
		return 0
	}
	if p.copyin(header+4, 0, 4) < 0 {
		return -14
	}
	slot := p.visibleTask(int32(p.word(0)))
	if slot < 0 {
		return slot
	}
	target := &tasks[slot]
	// This persona has no inheritable or ambient capabilities. Its
	// root checks are bounded by capBound, including across fork.
	var effective, permitted uint64
	if target.euid == 0 {
		effective = target.capBound
	}
	if target.uid == 0 || target.euid == 0 || target.suid == 0 {
		permitted = target.capBound
	}
	p.zero(size)
	p.set(0, uint64(uint32(effective))|permitted<<32)
	if size == 24 {
		p.set(12, effective>>32|permitted&0xffffffff00000000)
	}
	return p.copyout(data, 0, size)
}
