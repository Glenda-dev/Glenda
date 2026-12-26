//go:build glendaguest

package guest

// Buffered PREAD/PWRITE finish inside io_submit. The queue owns only the
// completion, never a user buffer, an open description or the shared loan.
// Handles are opaque syscall arguments, not user-mapped libaio rings.
type aioEvent struct {
	data, object uint64
	result       int64
}

type aioContext struct {
	owner, id, capacity, head, count uint64
	events                           [256]aioEvent
}

// Range over the array pointer. Copying this 96 KiB array for iteration
// can require a heap allocation in a resident without an allocator.
var aioContexts [16]aioContext
var aioSequence uint64

func findAIO(owner, id uint64) *aioContext {
	for i := range &aioContexts {
		ctx := &aioContexts[i]
		if ctx.owner == owner && ctx.id == id && id != 0 {
			return ctx
		}
	}
	return nil
}

const (
	aioExit = 1
	aioExec = 2
)

func (p *page) dropAIO(owner, reason uint64) {
	for i := range &aioContexts {
		ctx := &aioContexts[i]
		if ctx.owner == owner {
			ctx.owner = 0
			p.trace(1005, ctx.id, ctx.count, reason)
		}
	}
}

func (p *page) setupAIO(owner, n, ptr uint64) int64 {
	if p.copyin(ptr, 0, 8) < 0 {
		return -14
	}
	if n == 0 || p.word(0) != 0 {
		return -22
	}
	if n > uint64(len(aioContexts[0].events)) || aioSequence == 1<<63-1 {
		return -11
	}
	for i := range &aioContexts {
		ctx := &aioContexts[i]
		if ctx.owner == 0 {
			aioSequence++
			p.set(0, aioSequence)
			if p.copyout(ptr, 0, 8) < 0 {
				return -14
			}
			ctx.owner, ctx.id, ctx.capacity = owner, aioSequence, n
			ctx.head, ctx.count = 0, 0
			return 0
		}
	}
	return -11
}

func (p *page) aio(t *task, nr, a, b, c, d, e uint64) int64 {
	owner := p.groupSlot(t)
	if nr == 0 {
		return p.setupAIO(owner, uint64(uint32(a)), b)
	}
	if nr == 3 {
		// io_cancel checks aio_key before looking up a pending request.
		if b == 0 || b > userLimit-12 || p.copyin(b+8, 0, 4) < 0 {
			return -14
		}
		// All accepted requests have already completed.
		return -22
	}
	ctx := findAIO(owner, a)
	if nr == 4 {
		done := t.aioDone
		t.aioWait, t.aioDone = 0, 0
		if ctx == nil {
			return aioPartial(done, -22)
		}
		return p.getAIO(t, ctx, done, b, c, d, e)
	}
	if ctx == nil {
		return -22
	}
	if nr == 1 {
		ctx.owner = 0
		return 0
	}
	if int64(b) < 0 {
		return -22
	}
	for i := uint64(0); i < b; i++ {
		if ctx.count == ctx.capacity {
			return aioPartial(i, -11)
		}
		if c > userLimit-8-i*8 || p.copyin(c+i*8, 0, 8) < 0 {
			return aioPartial(i, -14)
		}
		if rc := p.submitAIO(ctx, p.word(0)); rc < 0 {
			return aioPartial(i, rc)
		}
	}
	return int64(b)
}

func aioPartial(done uint64, rc int64) int64 {
	if done != 0 {
		return int64(done)
	}
	return rc
}

func (p *page) submitAIO(ctx *aioContext, ptr uint64) int64 {
	if ptr > userLimit-64 || p.copyin(ptr, 0, 64) < 0 {
		return -14
	}
	// All three LP64 ABIs use the little-endian Linux iocb layout.
	data, rw, command := p.word(0), p.word(8)>>32, p.word(16)
	op, fd := command&65535, command>>32
	buf, size, off := p.word(24), p.word(32), p.word(40)
	flags, resfd := uint32(p.word(56)), p.word(56)>>32
	if p.word(48) != 0 || op > 1 || int64(off) < 0 || size > 1<<63-1-off {
		return -22
	}
	if flags&^1 != 0 || rw != 0 {
		return -95
	}
	mode := p.files(11, fd, 3, 0, 0) // F_GETFL
	if mode < 0 {
		return mode
	}
	if mode&0x200000 != 0 || mode&3 == 1 && op == 0 || mode&3 == 0 && op == 1 {
		return -9
	}
	if rc := p.files(7, fd, 0, 0, 0); rc < 0 {
		return rc
	}
	if p[9]&0170000 != 0100000 {
		return -95
	}
	if flags == 1 {
		// The persona cannot switch tasks between this preflight and the
		// counter write. Neither a full counter nor a wrong descriptor may
		// cause a file mutation before the request is rejected.
		kind := p.files(17, resfd, 0, 0, 0)
		if kind < 0 {
			return kind
		}
		if kind != 7 { // eventKind
			return -22
		}
		ready := p.files(21, resfd, 4, 0, 0)
		if ready < 0 {
			return ready
		}
		if ready&4 == 0 {
			return -11
		}
	}
	p.set(0, 0)
	if p.copyout(ptr+8, 0, 4) < 0 {
		return -14
	}
	result := p.fileTransfer(ctx.owner, 67+op, fd, buf, size, off, 0)
	// Both indices are smaller than capacity. A single subtraction also
	// handles non-power-of-two queues without a divide in the guest runtime.
	tail := ctx.head + ctx.count
	if tail >= ctx.capacity {
		tail -= ctx.capacity
	}
	ctx.events[tail] = aioEvent{data, ptr, result}
	ctx.count++
	p.trace(1006, ctx.id, op, uint64(result))
	if flags == 1 {
		p.set(0, 1)
		if rc := p.files(4, resfd, 8, 0, 0); rc != 8 {
			// The completion is already committed. Never invite a retry
			// of the write on a broken service invariant.
			p.trace(1004, fd, resfd, uint64(rc))
		}
	}
	return 0
}

func (p *page) getAIO(t *task, ctx *aioContext, done, min, max, ptr, timeout uint64) int64 {
	if min > max || int64(max) < 0 || done > max {
		return -22
	}
	immediate := false
	if timeout != 0 && t.deadline == 0 {
		ns := p.duration(timeout, 1000000000)
		if ns < 0 {
			return ns
		}
		if ns == 0 {
			immediate = true
		} else {
			t.deadline = p.now() + uint64(ns)
		}
	}
	for done < max && ctx.count != 0 {
		e := ctx.events[ctx.head]
		p.set(0, e.data)
		p.set(8, e.object)
		p.set(16, uint64(e.result))
		p.set(24, 0)
		if done >= userLimit/32 || ptr > userLimit-32-done*32 || p.copyout(ptr+done*32, 0, 32) < 0 {
			return aioPartial(done, -14)
		}
		ctx.head++
		if ctx.head == ctx.capacity {
			ctx.head = 0
		}
		ctx.count--
		done++
	}
	if done >= min || immediate || t.deadline != 0 && p.now() >= t.deadline {
		return int64(done)
	}
	if rc := p.beginWait(t, 0); rc < 0 {
		return aioPartial(done, rc)
	}
	rc := p.finishWait(t, 0)
	if t.blocked {
		t.aioWait, t.aioDone = ctx.id, done
		return rc
	}
	return aioPartial(done, rc)
}
