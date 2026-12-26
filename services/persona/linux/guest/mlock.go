//go:build glendaguest

package guest

// Resident user memory has no swap backing. Mappings already point to
// resident frames (including the pinned zero page). Locks account for
// virtual pages and forbid explicit discard while they are held. They do
// not allocate a second physical copy of a shared or copy-on-write page.
type lockedSpan struct{ start, end uint32 }

type lockState struct {
	spans  [128]lockedSpan // page numbers, sorted, disjoint, non-adjacent
	count  int
	pages  uint64
	future bool
}

var memoryLocks [65]lockState

const mapLocked = 0x2000

func (t *task) lockBudget() uint64 {
	if t.euid == 0 && t.capBound&(1<<14) != 0 { // CAP_IPC_LOCK
		return ^uint64(0)
	}
	return t.shared().soft[8] >> 12
}

func (s *lockState) overlaps(start, end uint64) bool {
	for i := 0; i < s.count; i++ {
		r := &s.spans[i]
		if uint64(r.start)<<12 >= end {
			break
		}
		if uint64(r.end)<<12 > start {
			return true
		}
	}
	return false
}

// edit calculates both the resulting range count and the page charge
// before moving anything. A failed split or resource limit is atomic.
// With apply=false this is also the preflight for destructive MAP_FIXED.
func (s *lockState) edit(start, end uint64, lock, apply bool, budget uint64) int64 {
	if start >= end || !lock && s.count == 0 {
		return 0
	}
	lo, hi := uint32(start>>12), uint32(end>>12)
	first := 0
	for first < s.count {
		n := s.spans[first].end
		if n > lo || lock && n == lo {
			break
		}
		first++
	}
	last := first
	pages := s.pages
	for last < s.count {
		r := s.spans[last]
		if r.start > hi || !lock && r.start == hi {
			break
		}
		pages -= uint64(r.end - r.start)
		last++
	}
	var a, b lockedSpan
	n := 0
	if lock {
		if first < last {
			lo = min(lo, s.spans[first].start)
			hi = max(hi, s.spans[last-1].end)
		}
		a, n = lockedSpan{lo, hi}, 1
		pages += uint64(hi - lo)
		if pages > budget {
			return -12
		}
	} else {
		if first == last {
			return 0
		}
		if startPage := s.spans[first].start; startPage < lo {
			a, n = lockedSpan{startPage, lo}, 1
			pages += uint64(lo - startPage)
		}
		if endPage := s.spans[last-1].end; endPage > hi {
			b = lockedSpan{hi, endPage}
			if n == 0 {
				a = b
			}
			n++
			pages += uint64(endPage - hi)
		}
	}
	delta := first + n - last
	if s.count+delta > len(s.spans) {
		return -12
	}
	if !apply {
		return 0
	}
	if delta > 0 {
		for i := s.count - 1; i >= last; i-- {
			s.spans[i+delta] = s.spans[i]
		}
	} else if delta < 0 {
		for i := last; i < s.count; i++ {
			s.spans[i+delta] = s.spans[i]
		}
	}
	if n > 0 {
		s.spans[first] = a
	}
	if n > 1 {
		s.spans[first+1] = b
	}
	s.count += delta
	s.pages = pages
	return 0
}

func (p *page) publishLocks(s *lockState, old uint64) int64 {
	if old != s.pages {
		return p.proc(27, s.pages, 0, 0, 0)
	}
	return 0
}

func (p *page) lockPages(t *task, nr, addr, length, flags uint64) int64 {
	s := &memoryLocks[p.groupSlot(t)]
	old := s.pages
	if nr == 231 { // munlockall
		s.count, s.pages, s.future = 0, 0, false
		return p.publishLocks(s, old)
	}
	if nr == 284 && flags&^uint64(1) != 0 || nr == 230 && (addr&^uint64(7) != 0 || addr&3 == 0) {
		return -22
	}
	budget := t.lockBudget()
	if nr != 229 && budget == 0 && t.shared().soft[8] == 0 {
		return -1
	}
	if nr == 230 { // mlockall, MCL_ONFAULT uses the same resident backing.
		if addr&1 != 0 {
			count := p.core(23, 0, 0, 16, 0)
			if count < 0 {
				return count
			}
			if count > int64(len(s.spans)) {
				return -12
			}
			var total, prev uint64
			for i := uint64(0); i < uint64(count); i++ {
				lo, hi := p.word(i*16), p.word(i*16+8)
				if lo < prev || hi <= lo || hi > userLimit || (lo|hi)&4095 != 0 {
					return -5
				}
				total += (hi - lo) >> 12
				prev = hi
			}
			if total > budget {
				return -12
			}
			for i := uint64(0); i < uint64(count); i++ {
				s.spans[i] = lockedSpan{uint32(p.word(i*16) >> 12), uint32(p.word(i*16+8) >> 12)}
			}
			s.count, s.pages = int(count), total
		}
		s.future = addr&2 != 0
		return p.publishLocks(s, old)
	}
	if addr >= userLimit || length > userLimit-addr {
		return -12
	}
	start, end := addr&^4095, round(addr+length)
	if start == end {
		return 0
	}
	if p.core(23, start, end-start, 0, 0) < 0 {
		return -12
	}
	if rc := s.edit(start, end, nr != 229, true, budget); rc < 0 {
		return rc
	}
	return p.publishLocks(s, old)
}

func (p *page) lockMapping(owner, addr, size, flags uint64, commit bool) int64 {
	s := &memoryLocks[owner]
	if !s.future && flags&mapLocked == 0 {
		return 0
	}
	t := &tasks[p[21]]
	budget := t.lockBudget()
	if flags&mapLocked != 0 && budget == 0 && t.shared().soft[8] == 0 {
		return -1
	}
	old := s.pages
	if s.edit(addr, addr+size, true, commit, budget) < 0 {
		return -11
	}
	return p.publishLocks(s, old)
}

func (p *page) forgetLocks(owner, start, end uint64) int64 {
	s := &memoryLocks[owner]
	if start == 0 && end == userLimit {
		// Exit drops the process entry, and exec resets its accounting.
		s.count, s.pages, s.future = 0, 0, false
		return 0
	}
	old := s.pages
	if rc := s.edit(start, end, false, true, 0); rc < 0 {
		return rc
	}
	return p.publishLocks(s, old)
}

func (s *lockState) contains(start, end uint64) bool {
	for i := 0; i < s.count; i++ {
		r := &s.spans[i]
		if uint64(r.start)<<12 > start {
			break
		}
		if uint64(r.end)<<12 >= end {
			return true
		}
	}
	return false
}

// The persona serializes memory operations. Reuse a single scratch set for
// the unusual case where moving a range might exhaust the split budget.
var remapCheck lockState

func (s *lockState) canMove(start, end, dest, limit uint64) bool {
	if s.count <= len(s.spans)-2 {
		return true
	}
	remapCheck.count, remapCheck.pages = s.count, s.pages
	for i := 0; i < s.count; i++ {
		remapCheck.spans[i] = s.spans[i]
	}
	return remapCheck.edit(start, end, false, true, 0) == 0 && remapCheck.edit(dest, limit, true, true, ^uint64(0)) == 0
}
