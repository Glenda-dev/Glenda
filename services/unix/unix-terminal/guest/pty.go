package guest

const (
	capacity = 8192
	ioError  = ^uint64(4)
	noDevice = ^uint64(18)
	noSpace  = ^uint64(27)
)

type fifo struct {
	bytes      [capacity]byte
	head, size uint64
}

func (f *fifo) full() bool  { return f.size == capacity }
func (f *fifo) push(c byte) { f.bytes[(f.head+f.size)%capacity] = c; f.size++ }
func (f *fifo) pop() byte   { c := f.bytes[f.head]; f.head = (f.head + 1) % capacity; f.size--; return c }

type pair struct {
	line                   terminal
	master, locked, closed bool
	slaves                 uint64
}

var pairs [16]pair

func (t *terminal) detach() {
	t.session = 0
	t.foreground = 0
	t.provisional = false
}

// The inherited PID 1 console lets an interactive initial shell operate.
// An explicit TIOCSCTTY claims it, or a new login session can acquire the
// unclaimed boot console. One session cannot own two controlling terminals.
func (t *terminal) acquire(p *page, explicit bool) uint64 {
	sid := p[25]
	if sid == 0 || p[22] != sid || p[24] == 0 {
		return permission
	}
	if t.session == sid {
		if explicit {
			t.provisional = false
		}
		return 0
	}
	if t.session != 0 && !t.provisional || tty.session == sid && t != &tty {
		return permission
	}
	for j := 0; j < len(pairs); j++ {
		if pairs[j].line.session == sid {
			return permission
		}
	}
	t.session = sid
	t.foreground = p[24]
	t.provisional = false
	return 0
}

// Leave the transport and existing master intact. Do not carry input,
// pending echoes, read timers or flow control into a new login.
func (t *terminal) hangup(g uint64) {
	t.detach()
	t.flush(g)
	t.echoCount, t.rxCount = 0, 0
	t.paused = false
	for j := 0; j < len(t.observed); j++ {
		t.observed[j] = 0
	}
}

func releaseSession(sid uint64) {
	if tty.session == sid {
		tty.detach()
	}
	for j := 0; j < len(pairs); j++ {
		t := &pairs[j].line
		if t.session == sid {
			t.detach()
		}
	}
}

// Additional handle 10 operations use arguments a..d in words 4..7. PTY
// identifiers range from 0 to 15, side 0 is master and 1 slave. Each slave
// open creates a reference. Close once per final open-description release.
//
//  6. Allocate a locked PTY and return its id.
//
//  7. Close (id,side). Master hangup signals the slave foreground group.
//
//  8. Open slave (id,noctty). A nonzero noctty suppresses acquisition.
//
//  9. Read (id,side,count,nonblock).
//
//  10. Write (id,side,count,nonblock).
//
//  11. Poll (id,side,events), including HUP and ERR independent of mask.
//
//  12. Ioctl (id,side,request,size) with the same loan rules as UART.
//
//  13. Test whether a master exists (id). The locked slave is still listed.
//
//  14. Open UART (0 permits acquisition, 1 suppresses it), or resolve
//     /dev/tty (2) to the caller's existing UART (0) or PTY (index+1).
//
//  15. Release controlling terminal at session leader exit (sid).
//
//  16. Hang up the current controlling tty. Zero means no controlling
//     terminal. UART returns 1 and a slave returns 2 + its PTY id.
func pseudo(op uint64, p *page, b loan) uint64 {
	id, side, a, n := p[4], p[5], p[6], p[7]
	switch op {
	case 6:
		for j := 0; j < len(pairs); j++ {
			q := &pairs[j]
			if !q.master && q.slaves == 0 && q.line.pending == 0 {
				*q = pair{}
				q.master = true
				q.locked = true
				q.line.virtual = true
				q.line.init(p)
				return uint64(j)
			}
		}
		return noSpace
	case 13:
		if id < uint64(len(pairs)) && pairs[id].master {
			return 1
		}
		return 0
	case 14:
		if id == 2 {
			sid := p[25]
			if sid != 0 {
				if tty.session == sid {
					return 0
				}
				for j := 0; j < len(pairs); j++ {
					if pairs[j].line.session == sid {
						return uint64(j + 1)
					}
				}
			}
			return ^uint64(5) // ENXIO
		}
		if id == 0 {
			tty.acquire(p, false)
		}
		return 0
	case 16:
		sid := p[25]
		if sid == 0 {
			return 0
		}
		if tty.session == sid {
			tty.hangup(p[0])
			return 1
		}
		for j := 0; j < len(pairs); j++ {
			if pairs[j].line.session == sid {
				pairs[j].line.hangup(p[0])
				return uint64(j + 2)
			}
		}
		return 0
	case 15:
		if id != 0 {
			releaseSession(id)
		}
		return 0
	}
	if id >= uint64(len(pairs)) || side > 1 {
		return invalid
	}
	q := &pairs[id]
	t := &q.line
	if op == 8 {
		if !q.master {
			return noDevice
		}
		if q.locked {
			return ioError
		}
		q.closed = false
		q.slaves++
		if side == 0 {
			t.acquire(p, false)
		}
		return 0
	}
	if side == 0 && !q.master || side == 1 && q.slaves == 0 {
		return noDevice
	}
	if op == 7 {
		if side == 0 {
			q.master = false
			t.signal(t.foreground, 1)
			t.detach()
		} else {
			q.slaves--
			if q.slaves == 0 {
				q.closed = true
				t.detach()
			}
		}
		return 0
	}
	if (op == 9 || op == 10) && a > p[3] {
		return fault
	}
	if (op == 9 || op == 10) && a == 0 {
		return 0
	}
	if side == 1 {
		if !q.master {
			if op == 9 {
				return 0
			}
			if op == 11 {
				return 0x18
			}
			return ioError
		}
		if op == 11 {
			return t.operate(4, p, b, a, n)
		}
		if op == 12 {
			return t.operate(3, p, b, a, n)
		}
		return t.operate(op-8, p, b, a, n)
	}
	switch op {
	case 9:
		if t.outbound.size == 0 {
			if q.closed {
				return ioError
			}
			return again
		}
		if a > t.outbound.size {
			a = t.outbound.size
		}
		for j := uint64(0); j < a; j++ {
			b.put(j, t.outbound.pop())
		}
		return a
	case 10:
		t.pump(p[0])
		done := uint64(0)
		for done < a && !t.inbound.full() {
			t.inbound.push(b.get(done))
			done++
		}
		t.pump(p[0])
		if done == 0 {
			return again
		}
		return done
	case 11:
		ready := uint64(0)
		if t.outbound.size != 0 {
			ready |= a & 1
		}
		if !t.inbound.full() {
			ready |= a & 4
		}
		if q.closed {
			ready |= 16
		}
		return ready
	case 12:
		switch a {
		case 0x80045430, 0x40045431, 0x80045439, 0x541b:
			if n < 4 || n > p[3] {
				return fault
			}
			switch a {
			case 0x80045430:
				b.store(0, uint32(id))
			case 0x40045431:
				q.locked = b.load(0) != 0
			case 0x80045439:
				b.store(0, 0)
				if q.locked {
					b.store(0, 1)
				}
			case 0x541b:
				b.store(0, uint32(t.outbound.size))
			}
			return 0
		case 0x540e, 0x5422:
			return notTTY
		}
		return t.ioctl(p, b, a, n)
	}
	return invalid
}
