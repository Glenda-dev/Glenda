//go:build glendaguest

package guest

// The backing root lives in the VM. User-visible IDs include a generation,
// and only a group leader owns the attachment list shared by its threads.
type shmSegment struct {
	id, key, size, uid, gid, mode                  uint64
	cpid, lpid, created, attached, detached, users uint64
	removed                                        bool
}
type shmView struct {
	start, end, index uint64
	readonly          bool
}

var segments [32]shmSegment
var attachments [65][32]shmView
var attached [65]uint64
var shmGeneration uint64

func (s *shmSegment) allows(t *task, bits uint64) bool {
	if t.euid == 0 {
		return true
	}
	perm := s.mode
	if s.uid == t.euid {
		perm >>= 6
	} else {
		group := s.gid == t.egid
		for i := uint64(0); i < t.groupCount; i++ {
			group = group || s.gid == t.groups[i]
		}
		if group {
			perm >>= 3
		}
	}
	return perm&bits == bits
}

func (p *page) shmget(t *task, key, size, flags uint64) int64 {
	key = uint64(uint32(key))
	if flags & ^uint64(03777) != 0 {
		return -22
	}
	free := -1
	for i := range segments {
		s := &segments[i]
		if s.id == 0 {
			free = i
		} else if key != 0 && s.key == key && !s.removed {
			if flags&03000 == 03000 {
				return -17
			}
			if size > s.size {
				return -22
			}
			if !s.allows(t, (flags|flags>>3|flags>>6)&7) {
				return -13
			}
			return int64(s.id)
		}
	}
	if key != 0 && flags&01000 == 0 {
		return -2
	}
	if size == 0 || size > 8<<20 {
		return -22
	}
	if free < 0 || shmGeneration >= 0x7fffffff>>5 {
		return -28
	}
	if rc := p.core(29, 0, uint64(free), round(size), 0); rc < 0 {
		return rc
	}
	shmGeneration++
	id := shmGeneration<<5 | uint64(free)
	segments[free] = shmSegment{id: id, key: key, size: size, uid: t.euid, gid: t.egid, mode: flags & 0777, cpid: p.getpid(t), created: p[19]}
	return int64(id)
}

func (p *page) destroySegment(i uint64) int64 {
	if rc := p.core(29, 2, i, 0, 0); rc < 0 {
		return rc
	}
	segments[i] = shmSegment{}
	return 0
}

func (p *page) shmctl(t *task, id, op, ptr uint64) int64 {
	s := &segments[id&31]
	if id == 0 || id != s.id {
		return -22
	}
	switch op {
	case 0: // IPC_RMID. Drop the key now and keep attached pages usable.
		if t.euid != 0 && t.euid != s.uid {
			return -1
		}
		if s.users == 0 {
			return p.destroySegment(id & 31)
		}
		s.key, s.removed = 0, true
		return 0
	case 2: // IPC_STAT. The three LP64 ABIs share this layout.
		if !s.allows(t, 4) {
			return -13
		}
		mode := s.mode
		if s.removed {
			mode |= 01000
		}
		p.zero(112)
		p.set(0, s.key|s.uid<<32)
		p.set(8, s.gid|s.uid<<32)
		p.set(16, s.gid|mode<<32)
		p.set(24, (s.id>>5)&65535)
		p.set(48, s.size)
		p.set(56, s.attached)
		p.set(64, s.detached)
		p.set(72, s.created)
		p.set(80, s.cpid|s.lpid<<32)
		p.set(88, s.users)
		return p.copyout(ptr, 0, 112)
	}
	return -22
}

func (p *page) shmat(t *task, id, addr, flags uint64) int64 {
	s := &segments[id&31]
	if id == 0 || id != s.id || flags & ^uint64(010000) != 0 || addr&4095 != 0 {
		return -22
	}
	perm, need := uint64(3), uint64(6)
	if flags&010000 != 0 {
		perm, need = 1, 4
	}
	if !s.allows(t, need) {
		return -13
	}
	owner := p.groupSlot(t)
	if attached[owner] >= 32 {
		return -12
	}
	n := round(s.size)
	if addr == 0 {
		va := p.core(6, mmapStart, n, 0x3000000000, 0)
		if va < 0 {
			return va
		}
		addr = uint64(va)
	}
	if addr >= userLimit || n > userLimit-addr {
		return -22
	}
	if rc := p.lockMapping(owner, addr, n, 0, false); rc < 0 {
		return rc
	}
	if rc := p.core(29, 1, id&31, addr, perm); rc < 0 {
		if rc == -17 {
			return -22
		}
		return rc
	}
	attachments[owner][attached[owner]] = shmView{addr, addr + n, id & 31, perm == 1}
	attached[owner]++
	s.users++
	s.attached, s.lpid = p[19], p.getpid(t)
	if rc := p.lockMapping(owner, addr, n, 0, true); rc < 0 {
		return rc
	}
	return int64(addr)
}

func (p *page) shmdt(t *task, addr uint64) int64 {
	owner := p.groupSlot(t)
	for i := uint64(0); i < attached[owner]; i++ {
		v := &attachments[owner][i]
		if v.start == addr {
			return p.unmapViews(owner, addr, v.end-addr)
		}
	}
	return -22
}

func inheritShm(owner, child uint64) {
	attached[child] = attached[owner]
	for i := uint64(0); i < attached[owner]; i++ {
		v := attachments[owner][i]
		attachments[child][i] = v
		segments[v.index].users++
	}
}

// Partial cuts would leave a fragmented attachment. Reject before modifying
// any page or replacing a previous mapping. Whole cuts detach normally.
func checkShm(owner, start, end uint64, write bool) int64 {
	for i := uint64(0); i < attached[owner]; i++ {
		v := &attachments[owner][i]
		if start < v.end && v.start < end {
			if write {
				if v.readonly {
					return -13
				}
			} else if start > v.start || end < v.end {
				return -22
			}
		}
	}
	return 0
}

func (p *page) cutShm(owner, start, end uint64) int64 {
	for i := attached[owner]; i > 0; i-- {
		v := attachments[owner][i-1]
		if start <= v.start && v.end <= end {
			s := &segments[v.index]
			s.users--
			s.detached, s.lpid = p[19], p.getpid(&tasks[p[21]])
			attached[owner]--
			attachments[owner][i-1] = attachments[owner][attached[owner]]
			if s.removed && s.users == 0 {
				if rc := p.destroySegment(v.index); rc < 0 {
					return rc
				}
			}
		}
	}
	return 0
}
