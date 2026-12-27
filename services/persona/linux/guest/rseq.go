//go:build glendaguest

package guest

// Per-thread Linux rseq registration. The CPU number is also a unique
// concurrency ID within the current address space. All lanes share node 0.
type rseqState struct {
	addr      uint64
	size, sig uint32
}

func (p *page) rseqIDs(addr uint64, unregister bool) bool {
	var cpu uint64
	if unregister {
		p.set(0, 0xffffffff00000000) // cpu_id = RSEQ_CPU_ID_UNINITIALIZED
	} else {
		cpu = p.returnCPU()
		p.set(0, cpu|cpu<<32)
	}
	if p.copyout(addr, 0, 8) < 0 {
		return false
	}
	p.set(0, cpu<<32) // node_id, mm_cid
	return p.copyout(addr+20, 0, 8) == 0
}

func (p *page) rseqCall(t *task, addr uint64, size, flags, sig uint32) int64 {
	r := &t.rseq
	if flags > 1 {
		return -22
	}
	if flags == 1 || r.addr != 0 {
		if r.addr == 0 || r.addr != addr || r.size != size {
			return -22
		}
		if r.sig != sig {
			return -1
		}
		if flags == 0 {
			return -16
		}
		if !p.rseqIDs(addr, true) {
			return -14
		}
		*r = rseqState{}
		return 0
	}
	if size < 32 || addr&31 != 0 {
		return -22
	}
	if addr == 0 || addr >= userLimit || uint64(size) > userLimit-addr || p.copyin(addr+8, 0, 8) < 0 {
		return -14
	}
	// A libc may reuse TLS containing another thread's stale descriptor.
	if p.word(0) != 0 {
		p.set(0, 0)
		if p.copyout(addr+8, 0, 8) < 0 {
			return -14
		}
	}
	if !p.rseqIDs(addr, false) {
		return -14
	}
	*r = rseqState{addr, size, sig}
	return 0
}

// Called with the stopped thread's address space selected, before returning
// from a scheduling point or serializing a signal frame. Never retain the
// user's descriptor across a return to userspace.
func (p *page) rseqResume(t *task) bool {
	r := t.rseq
	if r.addr == 0 {
		return true
	}
	if p.copyin(r.addr+8, 0, 12) < 0 {
		return false
	}
	cs, flags := p.word(0), uint32(p.word(8))
	if cs != 0 {
		if cs > userLimit-32 || p.copyin(cs, 0, 32) < 0 {
			return false
		}
		header, start, length, abort := p.word(0), p.word(8), p.word(16), p.word(24)
		if uint32(header) != 0 || start >= userLimit || length >= userLimit-start ||
			abort < 4 || abort >= userLimit || abort-start < length ||
			p.copyin(abort-4, 0, 4) < 0 || uint32(p.word(0)) != r.sig {
			return false
		}
		// The post-commit instruction is outside the restartable interval.
		inside := p[64]-start < length
		if inside && (flags != 0 || header>>32 != 0) {
			return false
		}
		p.set(0, 0)
		if p.copyout(r.addr+8, 0, 8) < 0 {
			return false
		}
		if inside {
			p[64] = abort
		}
	}
	return p.rseqIDs(r.addr, false)
}

// Failure to read or validate a registered descriptor forces SIGSEGV.
// Bypass the fixup when building this frame to avoid fault recursion.
func (p *page) rseqFault(t *task) uint64 {
	if t.sigmask&(1<<10) != 0 || t.shared().actions[11][0] < 2 {
		return p.exit(t, 11)
	}
	return p.writeSignalFrame(t, 11, 0, 0, nil)
}
