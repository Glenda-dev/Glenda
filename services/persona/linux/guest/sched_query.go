//go:build glendaguest

package guest

import "math/bits"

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

// A zero stored mask means the whole domain. Explicit empty requests are
// rejected. Thread creation copies the mask and exec retains it.
type cpuSet [4]uint64

func (m *cpuSet) empty() bool {
	return m[0]|m[1]|m[2]|m[3] == 0
}

func (m *cpuSet) allows(id uint64) bool {
	return m.empty() || id < 256 && m[id/64]&(1<<(id%64)) != 0
}

// ENV 392..395 describes online CPUs with an available execution slot.
// Return id+1 so zero can mean no eligible destination.
func (p *page) chooseCPU(m *cpuSet) uint64 {
	if !p.parallelActive() {
		if m.allows(0) {
			return 1
		}
		return 0
	}
	current := p[324]
	if current < 256 && m.allows(current) && p[392+current/64]&(1<<(current%64)) != 0 {
		return current + 1
	}
	for i := uint64(0); i < 4; i++ {
		word := p[392+i]
		if !m.empty() {
			word &= m[i]
		}
		if word != 0 {
			n := uint64(0)
			for word&1 == 0 {
				word >>= 1
				n++
			}
			return 64*i + n + 1
		}
	}
	return 0
}

// Request the four words together, under one policy lease. A kernel
// predating the selector rejects it with EINVAL. Only that case retries
// the original per-row query, never a malformed or denied reply.
func (p *page) onlineMask(mask *cpuSet) int64 {
	rc := p.core(20, 12, 0, 1, 0)
	if rc == -22 {
		return p.onlineRows(mask)
	}
	if rc < 0 {
		return rc
	}
	size, limit := p[12], p[13]
	if rc != 0 || size == 0 || size > limit || limit > 256 {
		return -5
	}
	var snapshot cpuSet
	var count uint64
	for i := uint64(0); i < 4; i++ {
		v := p[8+i]
		if i*64 >= limit && v != 0 || i*64 < limit && v>>(limit-i*64) != 0 {
			return -5
		}
		snapshot[i] = v
		count += uint64(bits.OnesCount64(v))
	}
	if count != size {
		return -5
	}
	*mask = snapshot
	return int64((limit + 63) / 64 * 8)
}

func (p *page) onlineRows(mask *cpuSet) int64 {
	var size, limit uint64
	for i := uint64(0); i == 0 || i < size; i++ {
		rc := p.core(20, 12, i, 0, 0)
		if rc < 0 {
			return rc
		}
		if i == 0 {
			size, limit = p[12], p[13]
		}
		id := uint64(rc)
		if size == 0 || size > limit || limit > 256 || id >= limit || p[12] != size || p[13] != limit {
			return -5
		}
		bit := uint64(1) << (id % 64)
		if mask[id/64]&bit != 0 {
			return -5
		}
		mask[id/64] |= bit
	}
	return int64((limit + 63) / 64 * 8)
}

// Linux returns a machine-word count in bytes, including holes in the set.
func (p *page) schedAffinity(pid int32, length, dest uint64) int64 {
	if length < 8 || length&7 != 0 {
		return -22
	}
	slot := p.visibleTask(pid)
	if slot < 0 {
		return slot
	}
	var mask cpuSet
	n := p.onlineMask(&mask)
	if n < 0 {
		return n
	}
	if length < uint64(n) {
		return -22
	}
	allowed := &tasks[slot].affinity
	for off := uint64(0); off < uint64(n); off += 8 {
		word := mask[off/8]
		if !allowed.empty() {
			word &= allowed[off/8]
		}
		p.set(off, word)
	}
	if p.copyout(dest, 0, uint64(n)) < 0 {
		return -14
	}
	return n
}

func (p *page) setAffinity(caller *task, pid int32, length, src uint64) int64 {
	slot := p.visibleTask(pid)
	if slot < 0 {
		return slot
	}
	target := &tasks[slot]
	if caller.euid != target.uid && caller.euid != target.euid &&
		(caller.euid != 0 || caller.capBound&(1<<23) == 0) {
		return -1
	}
	var online, mask cpuSet
	width := p.onlineMask(&online)
	if width < 0 {
		return width
	}
	if length > uint64(width) {
		length = uint64(width)
	}
	// Short masks are zero extended, long masks ignore unavailable CPUs.
	p.zero(uint64(width))
	if length != 0 && p.copyin(src, 0, length) < 0 {
		return -14
	}
	all := true
	for i := uint64(0); i*8 < uint64(width); i++ {
		mask[i] = online[i] & p.word(i*8)
		all = all && mask[i] == online[i]
	}
	if mask.empty() {
		return -22
	}
	if all && p[482] == 0 {
		mask = cpuSet{}
	}
	// Withdraw a sibling's old decision before publishing a narrower
	// mask. Queued syscall returns retain their original results.
	if !all && p.parallelActive() && p[321]&(1<<(uint64(slot)-1)) != 0 {
		if rc := p.core(20, 15, uint64(slot), 0, 0); rc < 0 {
			return rc
		}
	}
	target.affinity = mask
	p.vetoPinned(&mask)
	return 0
}

// One proposal per serialized ENV turn. Active masks are subsets of the
// current domain. Blocked tasks still need a permitted CPU for their wake.
func (p *page) checkCycle() {
	if !p.parallelActive() || p[480] == 0 || p[480] > 256 {
		return
	}
	p[481] = 1
	for i := 1; i < len(tasks); i++ {
		if tasks[i].active {
			p.vetoPinned(&tasks[i].affinity)
		}
	}
}

func (p *page) vetoPinned(mask *cpuSet) {
	if p[480] == 0 || p[480] > 256 || mask.empty() {
		return
	}
	id := p[480] - 1
	for i, word := range mask {
		if uint64(i) == id/64 {
			word &^= 1 << (id % 64)
		}
		if word != 0 {
			return
		}
	}
	p[481] = 2
}

// A retirement-only receipt is still an SMP call, including when the
// surviving CPUs have no free capacity. p[320] counts real free slots.
func (p *page) parallelActive() bool { return p[320] != 0 || p[483] != 0 }

// During an explicitly requested CPU cycle only, a yielding sibling may
// report the latest heartbeat. The normal yield result is unchanged.
func (p *page) cycleWitness(t *task, tag, tid, token uint64) {
	if p[484] != 1 || tag != 0x474c4359434c4531 || token == 0 || tid == 0 || tid > 0x7fffffff || tid == p[22] || p[481] != 1 || !p.parallelActive() {
		return
	}
	slot := p.visibleTask(int32(tid))
	if slot <= 0 || slot >= int64(len(tasks)) || uint64(slot) == p[21] || !tasks[slot].active || p[321]&(1<<(slot-1)) == 0 {
		return
	}
	leader := tasks[slot].leader
	if leader == 0 {
		leader = uint64(slot)
	}
	if leader == p.groupSlot(t) {
		p[485], p[486], p[487] = uint64(slot), tid, token
	}
}
