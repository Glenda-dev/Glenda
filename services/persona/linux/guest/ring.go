//go:build glendaguest

package guest

// Flags-zero io_uring. Only the current address space can submit. The
// resident dispatcher serializes threads and no operation suspends while
// holding an SQE, file description, transfer loan or completion slot.
const (
	ringKind = 11
	ringCQEs = 64
	ringSQEs = 0x10000000
)

// The table is indexed by group leader and UnixFiles' bounded slot. A
// reused slot cannot authorize an old mapping: the description generation
// and index must both match. Guest memory never contains a provider pointer.
type ringContext struct {
	key, entries, ring, sqes uint64
	head, tail, consumed     uint32
	revoked                  bool
}

var rings [65][8]ringContext

func (p *page) currentRing() *ringContext {
	owner := p.groupSlot(&tasks[p[21]])
	if p[9] >= 8 || p[8] == 0 {
		return nil
	}
	ctx := &rings[owner][p[9]]
	if ctx.key != p[8] {
		return nil
	}
	return ctx
}
func (p *page) cutRings(owner, start, end uint64) {
	for i := range rings[owner] {
		ctx := &rings[owner][i]
		if start == 0 && end == userLimit {
			if ctx.key != 0 {
				p.publishRing(ctx, 8)
			}
			*ctx = ringContext{}
			continue
		}
		if ctx.key != 0 && (ctx.ring != 0 && start <= ctx.ring && ctx.ring < end || ctx.sqes != 0 && start <= ctx.sqes && ctx.sqes < end) {
			// A subsequent MAP_FIXED at this address must never receive CQEs.
			ctx.revoked = true
			p.publishRing(ctx, 8)
			changedIO |= waiting
		}
	}
}

func (p *page) ringSetup(t *task, n, ptr uint64) int64 {
	if ptr == 0 || p.copyin(ptr, 0, 120) < 0 {
		return -14
	}
	if n == 0 || n > 64 || uint32(p.word(8)) != 0 || p.word(24)>>32 != 0 || p.word(32) != 0 {
		return -22
	}
	if t.filter != 0 {
		return -1
	}
	entries := uint64(1)
	for entries < n {
		entries *= 2
	}
	fd := p.files(34, 0, 1<<63, 0, 0)
	if fd < 0 {
		return fd
	}
	key, slot := p[8], p[9]
	if key == 0 || slot >= 8 {
		p.files(2, uint64(fd), 0, 0, 0)
		return -5
	}
	// The completion array precedes the SQ index array. Both share one
	// zeroed 4 KiB page; even the largest SQE table fits one more page.
	p.zero(120)
	p.set(0, entries|2*entries<<32)
	p.set(20, 1) // IORING_FEAT_SINGLE_MMAP
	p.set(40, 4<<32)
	p.set(48, 8|12<<32)
	p.set(56, 16|20<<32)
	p.set(64, ringCQEs+32*entries)
	p.set(80, 32|36<<32)
	p.set(88, 40|44<<32)
	p.set(96, 48|ringCQEs<<32)
	p.set(104, 52)
	if p.copyout(ptr, 0, 120) < 0 {
		p.files(2, uint64(fd), 0, 0, 0)
		return -14
	}
	rings[p.groupSlot(t)][slot] = ringContext{key: key, entries: entries}
	return fd
}

func (p *page) ringMap(addr, n, prot, flags, offset uint64) int64 {
	ctx := p.currentRing()
	if ctx == nil {
		return -1
	}
	if ctx.revoked {
		return -9
	}
	if prot != 3 || flags & ^uint64(0x8000|mapLocked) != 1 || addr == 0 || addr >= userLimit || addr&4095 != 0 || n > 4096 {
		return -22
	}
	switch offset {
	case 0, 0x8000000:
		if n < ringCQEs+36*ctx.entries {
			return -22
		}
		if ctx.ring != 0 {
			return -16
		}
	case ringSQEs:
		if n < 64*ctx.entries {
			return -22
		}
		if ctx.sqes != 0 {
			return -16
		}
	default:
		return -22
	}
	owner := p.groupSlot(&tasks[p[21]])
	if rc := p.lockMapping(owner, addr, 4096, flags, false); rc < 0 {
		return rc
	}
	if rc := p.core(1, addr, 4096, 3, 2); rc < 0 {
		return rc
	}
	if offset == ringSQEs {
		ctx.sqes = addr
		if rc := p.lockMapping(owner, addr, 4096, flags, true); rc < 0 {
			return rc
		}
		return int64(addr)
	}
	p.zero(64)
	p.set(8, ctx.entries-1|ctx.entries<<32)
	p.set(40, 2*ctx.entries-1|2*ctx.entries<<32)
	if p.copyout(addr, 0, 64) < 0 {
		p.core(2, addr, 4096, 0, 0)
		return -14
	}
	ctx.ring = addr
	if rc := p.lockMapping(owner, addr, 4096, flags, true); rc < 0 {
		return rc
	}
	return int64(addr)
}

// Decode the SQE from the current loan before invoking UnixFiles. The file
// operation runs under the caller's normal access and mapping checks.
func (p *page) ringRequest(owner uint64, ctx *ringContext) int64 {
	command, off, buf, length := p.word(0), p.word(8), p.word(16), p.word(24)
	if command&0xffffff00 != 0 || length>>32 != 0 || p.word(40) != 0 || p.word(48) != 0 || p.word(56) != 0 {
		return -95
	}
	op, fd := command&255, command>>32
	if op == 0 {
		if off != 0 || buf != 0 || length != 0 {
			return -22
		}
		return 0
	}
	if op != 22 && op != 23 {
		return -95
	}
	if off != ^uint64(0) && (int64(off) < 0 || length > 1<<63-1-off) {
		return -22
	}
	mode := p.files(11, fd, 3, 0, 0)
	if mode < 0 {
		return mode
	}
	if mode&0x200000 != 0 || op == 22 && mode&3 == 1 || op == 23 && mode&3 == 0 {
		return -9
	}
	if rc := p.files(7, fd, 0, 0, 0); rc < 0 {
		return rc
	}
	if p[9]&0170000 != 0100000 {
		return -95
	}
	if length != 0 && (buf >= userLimit || length > userLimit-buf) {
		return -14
	}
	if op == 22 && length != 0 && buf < ctx.ring+4096 && buf+length > ctx.ring {
		return -22
	}
	nr := uint64(67) + op - 22
	if off == ^uint64(0) {
		nr -= 4
		off = 0
	}
	return p.fileTransfer(owner, nr, fd, buf, length, off, 0)
}

// Guest stores advance SQ tail and CQ head. They can lower readiness
// without a syscall. Re-read each owned ring before a user-visible scan.
// Scheduler rechecks use the cached level only to select a task for retry.
func (p *page) refreshRings() int64 {
	owner := p.groupSlot(&tasks[p[21]])
	for i := range rings[owner] {
		ctx := &rings[owner][i]
		if ctx.key == 0 || ctx.ring == 0 {
			continue
		}
		level := uint64(8)
		if !ctx.revoked {
			level = ctx.level(p.ringHeader(ctx))
		}
		if rc := p.publishRing(ctx, level); rc == -9 {
			// Last local close. A recycled description has a different key.
			*ctx = ringContext{}
		} else if rc < 0 {
			return rc
		}
	}
	return 0
}

func (p *page) publishRing(ctx *ringContext, level uint64) int64 {
	return p.files(34, ctx.key, 1<<62|level, 0, 0)
}

func (ctx *ringContext) level(available int64) uint64 {
	if available < 0 || ctx.revoked {
		return 8
	}
	var level uint64
	if ctx.tail != ctx.consumed {
		level = 1
	}
	if uint64(available) < ctx.entries {
		level |= 4
	}
	return level
}

func (p *page) ringHeader(ctx *ringContext) int64 {
	if p.copyin(ctx.ring, 0, 48) < 0 {
		return -14
	}
	sq, cq := p.word(0), p.word(32)
	available := uint32(sq>>32) - ctx.head
	consumed := uint32(cq)
	if uint32(sq) != ctx.head || uint32(cq>>32) != ctx.tail || uint64(available) > ctx.entries ||
		consumed-ctx.consumed > ctx.tail-ctx.consumed ||
		p.word(8) != (ctx.entries-1|ctx.entries<<32) || p.word(40) != (2*ctx.entries-1|2*ctx.entries<<32) {
		return -22
	}
	ctx.consumed = consumed
	return int64(available)
}

func (p *page) ringSubmit(owner uint64, ctx *ringContext, submit uint64) int64 {
	if ctx.revoked || ctx.ring == 0 || ctx.sqes == 0 {
		return -14
	}
	available := p.ringHeader(ctx)
	// Observe any falling edge before refilling CQ or draining SQ. Both
	// transitions can occur between two epoll_wait calls.
	if rc := p.publishRing(ctx, ctx.level(available)); rc < 0 {
		return rc
	}
	if available < 0 {
		return available
	}
	if submit == 0 || available == 0 {
		return 0
	}
	// Probe the shared RW page before any file effect. One page covers
	// both queues; no user task can remap or mprotect it during submission.
	p.set(0, uint64(ctx.head))
	if p.copyout(ctx.ring, 0, 4) < 0 {
		return -14
	}
	done := uint64(0)
	for done < submit && done < uint64(available) {
		if uint64(ctx.tail-ctx.consumed) >= 2*ctx.entries {
			return aioPartial(done, -16)
		}
		index := uint64(ctx.head) & (ctx.entries - 1)
		if p.copyin(ctx.ring+ringCQEs+32*ctx.entries+4*index, 0, 4) < 0 {
			return aioPartial(done, -14)
		}
		sqe := uint64(uint32(p.word(0)))
		if sqe >= ctx.entries {
			return aioPartial(done, -22)
		}
		if p.copyin(ctx.sqes+64*sqe, 0, 64) < 0 {
			return aioPartial(done, -14)
		}
		user := p.word(32)
		result := p.ringRequest(owner, ctx)
		dest := ctx.ring + ringCQEs + 16*(uint64(ctx.tail)&(2*ctx.entries-1))
		ctx.head++
		ctx.tail++
		done++
		p.set(0, user)
		p.set(8, uint64(uint32(result)))
		p.set(16, uint64(ctx.head))
		p.set(24, uint64(ctx.tail))
		if p.copyout(dest, 0, 16) < 0 || p.copyout(ctx.ring, 16, 4) < 0 || p.copyout(ctx.ring+36, 24, 4) < 0 {
			// Never let a publication failure invite resubmission of a write.
			ctx.revoked = true
			changedIO |= waiting
			return -5
		}
		changedIO |= waiting
	}
	return int64(done)
}

func (p *page) ringEnter(t *task, fd, submit, min, flags, mask, size uint64) int64 {
	key, done := t.ringWait, t.ringDone
	t.ringWait, t.ringDone = 0, 0
	if t.waitnr != 426 {
		key, done = 0, 0
	}
	if flags&^uint64(1) != 0 {
		return -22
	}
	if mask != 0 {
		return -95
	}
	if t.filter != 0 {
		return aioPartial(done, -1)
	}
	kind := p.files(17, fd, 0, 0, 0)
	if kind < 0 {
		return aioPartial(done, kind)
	}
	if kind != ringKind {
		return aioPartial(done, -95)
	}
	ctx := p.currentRing()
	if ctx == nil {
		return aioPartial(done, -1)
	}
	if key != 0 {
		if key != ctx.key {
			return aioPartial(done, -9)
		}
		submit = 0
	}
	if min > 2*ctx.entries {
		return -22
	}
	n := p.ringSubmit(p.groupSlot(t), ctx, submit)
	if n > 0 || ctx.revoked {
		level := uint64(8)
		if !ctx.revoked {
			level = ctx.level(p.ringHeader(ctx))
		}
		if p.publishRing(ctx, level) < 0 {
			ctx.revoked = true
			if n > 0 {
				done += uint64(n)
			}
			return aioPartial(done, -5)
		}
	}
	if n < 0 {
		return aioPartial(done, n)
	}
	done += uint64(n)
	if flags == 0 || min <= uint64(ctx.tail-ctx.consumed) || ctx.revoked {
		return int64(done)
	}
	if rc := p.beginWait(t, 0); rc < 0 {
		return aioPartial(done, rc)
	}
	rc := p.finishWait(t, 0)
	if t.blocked {
		t.ringWait, t.ringDone = ctx.key, done
		return rc
	}
	return aioPartial(done, rc)
}
