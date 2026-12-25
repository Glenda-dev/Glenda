package guest

const (
	inlcr   = 0x40
	igncr   = 0x80
	icrnl   = 0x100
	ixon    = 0x400
	opost   = 1
	onlcr   = 4
	isig    = 1
	icanon  = 2
	echo    = 8
	echoe   = 16
	echok   = 32
	echonl  = 64
	noflush = 128
	tostop  = 256
	echoctl = 512
	echoke  = 2048
	iexten  = 32768
)

func (t *terminal) send(g uint64, c byte) uint64 {
	cr := c == '\n' && t.output&(opost|onlcr) == opost|onlcr
	if t.virtual {
		if t.outbound.full() || cr && t.outbound.size == capacity-1 {
			return again
		}
		if cr {
			t.outbound.push('\r')
		}
		t.outbound.push(c)
		return 0
	}
	if cr {
		return inline(g, '\r'|'\n'<<8, 2)
	}
	return inline(g, uint64(c), 1)
}

// Echo may expand an input byte into several control characters. Batch
// those bytes inside one bounded line-discipline pass without touching
// the user's loan. PTYs continue using their own FIFO.
func (t *terminal) echoByte(g uint64, c byte) {
	if t.virtual {
		t.send(g, c)
		return
	}
	if c == '\n' && t.output&(opost|onlcr) == opost|onlcr {
		t.queueEcho(g, '\r')
	}
	t.queueEcho(g, c)
}

func (t *terminal) queueEcho(g uint64, c byte) {
	t.echoData |= uint64(c) << (8 * t.echoCount)
	t.echoCount++
	if t.echoCount == 7 {
		t.flushEcho(g)
	}
}

func (t *terminal) flushEcho(g uint64) {
	if t.echoCount != 0 {
		inline(g, t.echoData, t.echoCount)
		t.echoData, t.echoCount = 0, 0
	}
}

func (t *terminal) notation(c byte) bool {
	return t.local&echoctl != 0 && (c < 32 && c != '\t' && c != '\n' || c == 127)
}

func (t *terminal) display(g uint64, c byte) {
	if t.local&echo == 0 {
		if c == '\n' && t.local&(icanon|echonl) == icanon|echonl {
			t.echoByte(g, c)
		}
		return
	}
	if t.notation(c) {
		t.echoByte(g, '^')
		c ^= 64
	}
	t.echoByte(g, c)
}

func (t *terminal) erase(g uint64) {
	t.end--
	c := t.queue[t.end]
	if t.local&(echo|echoe) == echo|echoe {
		width := 1
		if t.notation(c) {
			width = 2
		}
		for j := 0; j < width; j++ {
			t.echoByte(g, 8)
			t.echoByte(g, ' ')
			t.echoByte(g, 8)
		}
	}
}
func (t *terminal) discard() {
	t.start = 0
	t.end = 0
	t.complete = false
	t.literal = false
}

// Consume a special character, returning false for ordinary input.
// A zero-valued control character is disabled on both supported targets.
func (t *terminal) special(g uint64, c byte) bool {
	if c == 0 {
		return false
	}
	if t.input&ixon != 0 {
		if c == t.cc[9] {
			t.paused = true
			return true
		}
		if c == t.cc[8] {
			t.paused = false
			return true
		}
	}
	if t.local&isig != 0 {
		var sig uint64
		if c == t.cc[0] {
			sig = 2
		} else if c == t.cc[1] {
			sig = 3
		} else if c == t.cc[10] {
			sig = 20
		}
		if sig != 0 {
			if t.local&noflush == 0 {
				t.discard()
			}
			t.paused = false
			t.display(g, c)
			t.signal(t.foreground, sig)
			return true
		}
	}
	if t.local&icanon == 0 {
		return false
	}
	switch c {
	case t.cc[4]:
		t.complete = true
		return true
	case t.cc[2]:
		if t.end != t.start {
			t.erase(g)
			if t.local&echoe == 0 {
				t.display(g, c)
			}
		}
		return true
	case t.cc[3]:
		if t.local&echoke != 0 && t.local&echoe != 0 {
			for t.end > t.start {
				t.erase(g)
			}
		} else {
			t.end = t.start
			t.display(g, c)
			if t.local&(echo|echok) == echo|echok {
				t.echoByte(g, '\n')
			}
		}
		return true
	}
	if t.local&iexten != 0 {
		switch c {
		case t.cc[14]:
			word := false
			for t.end > t.start {
				prev := t.queue[t.end-1]
				if prev == ' ' || prev == '\t' {
					if word {
						break
					}
				} else {
					word = true
				}
				t.erase(g)
			}
			return true
		case t.cc[15]:
			t.literal = true
			if t.local&(echo|echoctl) == echo|echoctl {
				t.echoByte(g, '^')
				t.echoByte(g, 8)
			}
			return true
		case t.cc[12]:
			if t.local&echo != 0 {
				t.display(g, c)
				t.echoByte(g, '\n')
				for j := t.start; j < t.end; j++ {
					t.display(g, t.queue[j])
				}
			}
			return true
		}
	}
	return false
}

// Keep one completed canonical line until fully consumed. Bound work even
// when the UART supplies an uninterrupted stream of ignored characters.
func (t *terminal) pump(g uint64) {
	t.fill(g, inputSize)
}

// A raw read consumes at most the requested amount. In particular, an
// interactive reader taking one keystroke must not pre-process the next
// command under a mode that it is about to restore.
func (t *terminal) fill(g, limit uint64) {
	for j := 0; j < inputSize && !t.complete && t.pending == 0 && t.end < inputSize; j++ {
		if t.local&icanon == 0 && t.end-t.start >= limit {
			break
		}
		var v uint64
		if t.virtual {
			if t.inbound.size == 0 {
				break
			}
			v = uint64(t.inbound.pop())
		} else {
			limitRX := uint64(inputSize - j)
			if t.local&icanon == 0 && limit-(t.end-t.start) < limitRX {
				limitRX = limit - (t.end - t.start)
			}
			v = t.receive(g, limitRX)
		}
		if v > 255 {
			break
		}
		c := byte(v)
		literal := t.literal
		t.literal = false
		if !literal {
			if c == '\r' {
				if t.input&igncr != 0 {
					continue
				}
				if t.input&icrnl != 0 {
					c = '\n'
				}
			} else if c == '\n' && t.input&inlcr != 0 {
				c = '\r'
			}
			if t.special(g, c) {
				continue
			}
		}
		if t.local&icanon != 0 {
			if !literal && (c == '\n' || c != 0 && (c == t.cc[11] || t.local&iexten != 0 && c == t.cc[16])) {
				t.complete = true
			} else if t.end == inputSize-1 {
				continue
			}
		}
		t.display(g, c)
		t.queue[t.end] = c
		t.end++
	}
	t.flushEcho(g)
}

// A blocked read has a stronger condition than POLLIN. New bytes
// restart the inter-byte timer without resuming the user instruction.
func (t *terminal) readable(gate, slot, count uint64) bool {
	if t.local&icanon != 0 {
		return t.complete
	}
	minimum := uint64(t.cc[6])
	if minimum > count {
		minimum = count
	}
	timeout := uint64(t.cc[5]) * 100000000
	available := t.end - t.start
	if available >= minimum && (available != 0 || timeout == 0) {
		return true
	}
	if timeout == 0 || minimum != 0 && available == 0 {
		return false
	}
	now := call(gate, 0, 7, 0, 0, 0, 0)
	if t.deadline[slot] == 0 || t.observed[slot] != available {
		t.deadline[slot] = now + timeout
		t.observed[slot] = available
	}
	return now >= t.deadline[slot]
}

func (t *terminal) read(p *page, b loan, n, nonblock uint64) uint64 {
	t.fill(p[0], n)
	if t.pending != 0 {
		return again
	}
	// On hangup, drain a buffered prefix even without a delimiter.
	if t.local&icanon != 0 {
		if !t.complete && !t.hung {
			return again
		}
	} else if !t.hung {
		slot := p[21]
		if slot >= 65 {
			return invalid
		}
		if nonblock != 0 {
			if t.end == t.start {
				return again
			}
		} else if !t.readable(p[0], slot, n) {
			return again
		}
		t.deadline[slot] = 0
	}
	if n > t.end-t.start {
		n = t.end - t.start
	}
	for j := uint64(0); j < n; j++ {
		b.put(j, t.queue[t.start+j])
	}
	t.start += n
	if t.start == t.end {
		t.discard()
	} else if t.local&icanon == 0 {
		t.end -= t.start
		for j := uint64(0); j < t.end; j++ {
			t.queue[j] = t.queue[t.start+j]
		}
		t.start = 0
	}
	return n
}
