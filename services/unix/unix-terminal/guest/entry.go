// Package guest supplies the resident UART line discipline and controlling
// session. The gateway serializes calls for the lifetime of one terminal.
package guest

import "unsafe"

const (
	permission = ^uint64(0)
	again      = ^uint64(10)
	fault      = ^uint64(13)
	invalid    = ^uint64(21)
	notTTY     = ^uint64(24)
	inputSize  = 4096
)

type page [512]uint64
type loan struct{ base unsafe.Pointer }

func address(v uint64) unsafe.Pointer { return *(*unsafe.Pointer)(unsafe.Pointer(&v)) }
func (b loan) get(i uint64) byte      { return *(*byte)(unsafe.Add(b.base, i)) }
func (b loan) put(i uint64, v byte)   { *(*byte)(unsafe.Add(b.base, i)) = v }
func (b loan) load(i uint64) uint32 {
	return uint32(b.get(i)) | uint32(b.get(i+1))<<8 | uint32(b.get(i+2))<<16 | uint32(b.get(i+3))<<24
}
func (b loan) store(i uint64, v uint32) {
	b.put(i, byte(v))
	b.put(i+1, byte(v>>8))
	b.put(i+2, byte(v>>16))
	b.put(i+3, byte(v>>24))
}

type terminal struct {
	active, paused, literal, complete bool
	virtual, provisional              bool
	inbound, outbound                 fifo
	session, foreground               uint64
	pending                           uint64
	input, output, control, local     uint32
	ispeed, ospeed                    uint32
	cc                                [19]byte
	window                            uint64
	queue                             [inputSize]byte
	deadline                          [65]uint64
	observed                          [65]uint64
	start, end                        uint64
	rx, rxCount, echoData, echoCount  uint64
	hung                              bool
}

var tty terminal

func (t *terminal) init(p *page) {
	t.active = true
	t.input = icrnl | ixon
	t.output = opost | onlcr
	t.control = 0xbf
	t.ispeed, t.ospeed = 38400, 38400
	t.local = isig | icanon | echo | echoe | echok | echoctl | echoke | iexten
	t.cc[0], t.cc[1], t.cc[2], t.cc[3] = 3, 28, 127, 21
	t.cc[4], t.cc[6], t.cc[8], t.cc[9], t.cc[10] = 4, 1, 17, 19, 26
	t.cc[12], t.cc[13], t.cc[14], t.cc[15] = 18, 15, 23, 22
	t.window = 24 | 80<<16
	if !t.virtual && p[22] == 1 {
		t.provisional = true
		t.session = p[25]
		t.foreground = p[24]
	}
}

// Entry handles terminal service 10. arg borrows the aligned call page for
// one call. Words [0,2,3] are the gate, loan address and capacity. [4,5] are
// a,b. [21..25] identify slot, pid, ppid, pgid and sid. Console handle 7 transports raw bytes.
//
//   - 1 reads up to a bytes. b!=0 requests nonblocking semantics.
//   - 2 writes a bytes. Counts exclude inserted output carriage returns.
//   - 3 issues ioctl a. b is the byte length of a little-endian loan for
//     pointer requests, or the scalar value for immediate requests.
//   - 4 returns ready poll bits selected by a (input 1 and output 4).
//   - 5 samples UART and removes one pending signal, returning pgid<<32
//     plus signal number, or zero. For a=0, output word 8 is one only
//     if no signal was delivered and UART signal generation is disabled.
//     With a=1 cancel the caller’s read timer instead. The caller delivers to the entire group.
//
// Negative values are errno. The service never sleeps. On -EAGAIN the
// persona retries blocking operations after polling and servicing signals.
// The persona must validate target process group membership before TIOCSPGRP.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*page)(address(arg))
	if p[0] == 0 || (p[3] != 0 && (p[2] == 0 || p[2] > ^uint64(0)-p[3])) {
		return fault
	}
	return dispatch(op, p, loan{address(p[2])})
}

func dispatch(op uint64, p *page, b loan) uint64 {
	t := &tty
	if !t.active {
		t.init(p)
	}

	if op >= 6 && op <= 16 {
		return pseudo(op, p, b)
	}
	return t.operate(op, p, b, p[4], p[5])
}

func (t *terminal) operate(op uint64, p *page, b loan, n, arg uint64) uint64 {
	background := t.session != 0 && p[25] == t.session && p[24] != 0 && p[24] != t.foreground
	switch op {
	case 1, 2:
		if n > p[3] {
			return fault
		}
		if n == 0 {
			return 0
		}
		if background && (op == 1 || t.local&tostop != 0) {
			t.signal(p[24], 20+op)
			return again
		}
		if op == 1 {
			return t.read(p, b, n, arg)
		}
		if t.paused {
			t.pump(p[0])
			if t.paused {
				return again
			}
		}
		if !t.virtual {
			return t.serialWrite(p[0], b, n)
		}
		for j := uint64(0); j < n; j++ {
			if r := t.send(p[0], b.get(j)); int64(r) < 0 {
				if j == 0 {
					return r
				}
				return j
			}
		}
		return n
	case 3:
		return t.ioctl(p, b, n, arg)
	case 4:
		if n>>32 != 0 {
			slot, count := n>>32, (n>>16)&65535
			if slot >= 65 || count == 0 {
				return invalid
			}
			t.fill(p[0], count)
			if t.hung {
				return 0x18
			}
			if t.readable(p[0], slot, count) {
				return 1
			}
			return 0
		}
		t.fill(p[0], 1)
		if t.hung {
			return 0x18
		}
		ready := uint64(0)
		if t.complete || t.local&icanon == 0 && t.end > t.start {
			ready |= 1
		}
		if !t.paused && (!t.virtual || !t.outbound.full()) {
			ready |= 4
		}
		return ready & n
	case 5:
		// A cancelled read must not lend its VTIME to the next call or
		// to a new owner of this slot. Leave queued signals untouched.
		if n == 1 {
			slot := p[21]
			if slot == 0 || slot >= 65 {
				return invalid
			}
			t.deadline[slot] = 0
			for j := 0; j < len(pairs); j++ {
				pairs[j].line.deadline[slot] = 0
			}
			return 0
		}
		// Explicit reply to the signal sample only. Older callers ignore
		// this output. A queued PTY or console signal always wins.
		p[8] = 0
		for j := 0; j < len(pairs); j++ {
			line := &pairs[j].line
			if line.pending != 0 {
				sig := line.pending
				line.pending = 0
				return sig
			}
		}
		if t.pending == 0 && t.local&isig != 0 {
			t.fill(p[0], 1)
		}
		r := t.pending
		if r == 0 && t.local&isig == 0 {
			p[8] = 1
		}
		t.pending = 0
		return r
	}
	return invalid
}

func (t *terminal) signal(group, num uint64) {
	if group != 0 && t.pending == 0 {
		t.pending = group<<32 | num
	}
}
