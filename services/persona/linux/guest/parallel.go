//go:build glendaguest

package guest

import "math/bits"

// A round only tracks runnable, unleased slots that have not yet been
// served. A dependency chain can transfer a wake immediately, but cannot
// repeatedly jump in front of the same still-eligible thread. The bitmap
// is private to the Persona decision, never an execution permission.
var unserved uint64

func (p *page) wakeReady() bool {
	return p[473]&2 != 0 && p[471] != 0 && (p[320] > 1 || p[320] != 0 && p[473]&4 != 0)
}

func (p *page) wakeCandidates(mask, pending uint64) uint64 {
	if p[473]&4 != 0 {
		unserved &= mask
		if unserved == 0 {
			unserved = mask
		}
		// A signal can affect progress even for a recently served slot.
		// Preserve its ordinary chance of selection.
		mask &= unserved | pending
	}
	if p.wakeReady() && mask&p[471] != 0 {
		p[474] = 1
		return mask & p[471]
	}
	return mask
}

// A successful FUTEX_WAIT has one predetermined result. Complete
// it at dispatch only after withdrawing this exact registration. The trap
// saved the original number and rewound the PC. Every exceptional path
// still retries through the regular signal, rseq, filter and trace logic.
func (p *page) finishWake(t *task) {
	if p[473]&1 == 0 || !t.blocked || !t.awoken || t.waitnr != 98 || t.futexAddr == 0 ||
		!t.active || !t.started || t.exiting || t.filter != 0 ||
		t.rseq.addr != 0 || t.alarm != 0 || t.returning || t.replace || traceAll {
		return
	}
	// WAKE already removed this waiter and schedule cancelled its exact
	// registration. An expired or shared timed wait retains the ordinary
	// restart path, including its existing wake versus timeout ordering.
	if t.deadline != 0 && (p[473]&8 == 0 || t.futexShared || p.now() >= t.deadline) {
		return
	}
	reg, nr, width := uint64(40), uint64(98), uint64(4)
	switch p[1] {
	case 62:
		reg, nr, width = xAX, 202, 2
	case 183:
	case 243:
		reg = 49
	case 258:
		reg = 43
	default:
		return
	}
	if p[reg] != nr || p[64] >= userLimit-width {
		return
	}
	p[64] += width
	p[p.argreg()] = 0
	t.blocked, t.awoken, t.futexShared = false, false, false
	t.waitnr, t.futexAddr, t.futexMask, t.deadline = 0, 0, 0, 0
	p[472] = 1
}

// ENV 320..327 are private to the policy call. The kernel supplies available
// processors including this one, already leased slots, user ns+1 (0 for idle
// or initial entry), the actual trap CPU, and local system ns. The policy
// returns an offer set, a local-call mask, and a fresh scheduling decision.
// All 64 slots can participate. No other CPU touches this page concurrently.
func (p *page) offerPeers(ready uint64) {
	p[322] = 0
	if p[320] < 2 {
		return
	}
	// Rotate the slot following current into bit zero. Bit 63 is
	// current itself, even when current is slot 64. Visit only set bits
	// and keep exactly the same order for a partial offer.
	current := p[21]
	ranked := bits.RotateLeft64(ready&^p[321], -int(current)) & (1<<63 - 1)
	remaining := p[320] - 1
	for ; ranked != 0 && remaining != 0; ranked &= ranked - 1 {
		i := ((current + uint64(bits.TrailingZeros64(ranked))) & 63) + 1
		bit := uint64(1) << (i - 1)
		t := &tasks[i]
		// Every offer has previously run on its own and completed all
		// first-entry work. Do not bypass signal delivery, priority
		// selection, TLS initialization, rseq fixup or a blocked syscall.
		if !t.active || !t.affinity.empty() || t.flushTicket != 0 || !t.peerReady || t.rseq.addr != 0 ||
			t.exiting || t.blocked || t.parent != 0 || t.setTid != 0 || t.waitnr != 0 || t.alarm != 0 {
			continue
		}
		p[322] |= bit
		p.authorizeLocal(i)
		remaining--
	}
}

// The Persona supplies immutable identity, clock and CPU operations per permit.
// The fast path is ineligible if any filter, tracing or first-call side
// effect must run. A descriptor cannot authorize an operation on another address space.
func (p *page) authorizeLocal(i uint64) {
	t := &tasks[i]
	if traceAll || t.flushTicket != 0 || !t.active || !t.started || t.filter != 0 || t.exiting ||
		t.rseq.addr != 0 || t.blocked || t.alarm != 0 || t.waitnr != 0 {
		return
	}
	p[325] |= uint64(1) << (i - 1)
	p[328+i-1] = t.tgid // zero selects this task's own identity
	// Register offsets and syscall numbers belong to Linux policy.
	p[456], p[457], p[458], p[459] = 8, p.argreg()-32, 178, 172
	p[460], p[461], p[462] = 173, 113, 168
	p[463], p[464] = p[457], p[457]+1
	p[465] = 1<<1 | 1<<4 | 1<<6 | 1<<7 // clocks using the monotonic counter
	p[495] = 1<<0 | 1<<5               // CLOCK_REALTIME and CLOCK_REALTIME_COARSE, same UTC source as clock()
	switch p[1] {
	case 62:
		p[456], p[458], p[459] = xAX-32, 186, 39
		p[460], p[461], p[462] = 110, 228, 309
		p[463], p[464] = xDI-32, xSI-32
	case 243:
		p[456] = 17
	case 258:
		p[456] = 11
	}
	// The policy supplies both the operation number and exact flag
	// value. Filtered and traced slots were excluded before publication.
	if p[488] != 0 {
		p[489] = 98<<32 | 129
		if p[1] == 62 {
			p[489] = 202<<32 | 129
		}
	}
	// One immutable vector of (operation, result) pairs per publication.
	// Peers with different credentials keep their ordinary service route.
	// The next set*id call returns through policy and gets a new grant.
	if t.uid|t.euid|t.gid|t.egid > 0xffffffff {
		return
	}
	if p[470] == 0 {
		p[466], p[467] = 174<<32|t.uid, 175<<32|t.euid
		p[468], p[469] = 176<<32|t.gid, 177<<32|t.egid
		if p[1] == 62 {
			p[466], p[467] = 102<<32|t.uid, 107<<32|t.euid
			p[468], p[469] = 104<<32|t.gid, 108<<32|t.egid
		}
	}
	if t.uid == p[466]&0xffffffff && t.euid == p[467]&0xffffffff &&
		t.gid == p[468]&0xffffffff && t.egid == p[469]&0xffffffff {
		p[470] |= uint64(1) << (i - 1)
	}
}

// Keep an identity published by getcpu or rseq bound to its dispatch.
// A scheduling decision may already have selected a different CPU.
func (p *page) returnCPU() uint64 {
	if !p.parallelActive() {
		return 0
	}
	p[455] = 1
	if p[396] != 0 {
		return p[396] - 1
	}
	return p[324]
}

func (p *page) getCPU(cpu, node uint64) int64 {
	if cpu != 0 {
		p.set(0, p.returnCPU())
		if p.copyout(cpu, 0, 4) < 0 {
			return -14
		}
	}
	if node != 0 {
		// The admitted resident arena currently belongs to one NUMA node.
		p.set(0, 0)
		if p.copyout(node, 0, 4) < 0 {
			return -14
		}
	}
	return 0
}

// Word 493 is 1 on a primary async turn and 2 on its supplemental
// selections. Only the former may collect a suspended syscall, including
// one whose result is already parked in its private receipt slot.
func (p *page) refillCandidates(mask uint64) uint64 {
	if p[493] == 0 {
		return mask
	}
	for left := mask; left != 0; left &= left - 1 {
		slot := bits.TrailingZeros64(left) + 1
		if tasks[slot].flushTicket != 0 {
			mask &^= uint64(1) << (slot - 1)
		}
	}
	return mask
}

// Offers skip all first-entry and wait work. A distinct hint may ask
// the kernel to run the regular selector again for those candidates.
// Nothing here issues a grant, chooses a destination or consumes a wait.
func (p *page) suggestRefill(candidates, selected uint64) {
	if p[398] != 1 || selected == 0 || selected > 64 || p[320] < 2 || p[483] != 0 {
		return
	}
	used := p[322] | uint64(1)<<(selected-1)
	if p.refillCandidates(candidates&^(used|p[321])) != 0 {
		p[398] = 2
	}
}
