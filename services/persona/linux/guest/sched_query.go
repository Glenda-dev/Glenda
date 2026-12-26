//go:build glendaguest

package guest

// Linux priority bounds describe the numeric ABI, not permission to install
// a policy. The resident currently schedules all tasks as SCHED_OTHER.
func schedPriorityBound(policy int32, maximum bool) int64 {
	switch policy {
	case 0, 3, 5, 6, 7: // OTHER, BATCH, IDLE, DEADLINE, EXT
		return 0
	case 1, 2: // FIFO, RR
		if maximum {
			return 99
		}
		return 1
	}
	return -22
}

const schedIntervalNS = 1_000_000_000 / 100

func (p *page) schedPolicy(pid int32, interval bool, dest uint64) int64 {
	if slot := p.visibleTask(pid); slot < 0 {
		return slot
	}
	if !interval {
		return 0 // SCHED_OTHER
	}
	// kernel/arch/src/resident.rs arms hz/100 on the running CPU.
	// This is the nominal rotation period, not a guaranteed timeslice.
	p.set(0, 0)
	p.set(8, schedIntervalNS)
	return p.copyout(dest, 0, 16)
}

// sched_getattr accepts any byte count from the original Linux v0 ABI
// to one page. Return only the known prefix and clear the caller's tail.
func (p *page) schedAttr(pid int32, dest uint64, size, flags uint32) int64 {
	if dest == 0 || size < 48 || size > 4096 || flags != 0 {
		return -22
	}
	if slot := p.visibleTask(pid); slot < 0 {
		return slot
	}
	raw := p.proc(24, 0, 0, uint64(pid), 0)
	if raw < 0 {
		return raw
	}
	length := uint64(size)
	if length > 56 {
		length = 56
	}
	p.zero(uint64(size))
	p.set(0, length)                  // size, SCHED_OTHER
	p.set(16, uint64(uint32(20-raw))) // sched_nice, sched_priority=0
	p.set(24, schedIntervalNS)
	p.set(48, 1024<<32) // unrestricted utilization range [0,1024]
	return p.copyout(dest, 0, uint64(size))
}
