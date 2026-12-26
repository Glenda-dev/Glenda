package guest

// Linux asm-generic uses a 36-byte termios and appends two 32-bit speeds
// for termios2. Both interfaces operate on the same N_TTY state.
var baudRates = [32]uint32{
	0, 50, 75, 110, 134, 150, 200, 300,
	600, 1200, 1800, 2400, 4800, 9600, 19200, 38400,
	0, 57600, 115200, 230400, 460800, 500000, 576000, 921600,
	1000000, 1152000, 1500000, 2000000, 2500000, 3000000, 3500000, 4000000,
}

func baudRate(code, custom uint32) uint32 {
	if code == 0x1000 { // BOTHER
		return custom
	}
	return baudRates[code&15|(code>>8)&16]
}

func (t *terminal) ioctl(p *page, b loan, req, size uint64) uint64 {
	g := p[0]
	switch req {
	case 0x540e: // TIOCSCTTY
		return t.acquire(p, true)
	case 0x5422: // TIOCNOTTY
		if t.session == 0 || t.session != p[25] {
			return notTTY
		}
		if p[22] != p[25] {
			return permission
		}
		t.detach()
		return 0
	case 0x5409: // Nonzero TCSBRK requests synchronous drain.
		if size == 0 {
			return notTTY
		}
		if t.paused {
			return again
		}
		return 0
	case 0x540a: // TCXONC
		switch size {
		case 0, 1:
			t.paused = size == 0
		case 2:
			return t.send(g, t.cc[9])
		case 3:
			return t.send(g, t.cc[8])
		default:
			return invalid
		}
		return 0
	case 0x540b: // TCFLSH
		if size > 2 {
			return invalid
		}
		if t.virtual && size != 0 {
			t.outbound = fifo{}
		}
		if size != 1 {
			t.flush(g)
		}
		return 0
	}
	if size > p[3] {
		return fault
	}
	switch req {
	case 0x5401, 0x5402, 0x5403, 0x5404, 0x802c542a, 0x402c542b, 0x402c542c, 0x402c542d:
		extended := req > 0xffff
		if size < 36 || (extended && size < 44) {
			return fault
		}
		if req == 0x5401 || req == 0x802c542a {
			b.store(0, t.input)
			b.store(4, t.output)
			b.store(8, t.control)
			b.store(12, t.local)
			b.put(16, 0)
			for j := uint64(0); j < 19; j++ {
				b.put(17+j, t.cc[j])
			}
			if extended {
				b.store(36, t.ispeed)
				b.store(40, t.ospeed)
			}
			return 0
		}
		if b.get(16) != 0 {
			return invalid
		}
		if req == 0x5404 || req == 0x402c542d {
			t.flush(g)
		}
		old := t.local
		t.input = b.load(0)
		t.output = b.load(4)
		t.control = b.load(8)
		if extended {
			t.ispeed, t.ospeed = b.load(36), b.load(40)
		}
		t.ospeed = baudRate(t.control&0x100f, t.ospeed)
		if input := (t.control >> 16) & 0x100f; input != 0 {
			t.ispeed = baudRate(input, t.ispeed)
		} else {
			t.ispeed = t.ospeed
		}
		t.local = b.load(12)
		for j := uint64(0); j < 19; j++ {
			t.cc[j] = b.get(17 + j)
		}
		if t.input&ixon == 0 {
			t.paused = false
		}
		if old&icanon != t.local&icanon {
			t.complete = t.local&icanon != 0 && t.end > t.start
			t.literal = false
		}
		for j := 0; j < 65; j++ {
			t.deadline[j] = 0
		}
		return 0
	case 0x5413, 0x5414: // TIOCGWINSZ, TIOCSWINSZ
		if size < 8 {
			return fault
		}
		if req == 0x5413 {
			b.store(0, uint32(t.window))
			b.store(4, uint32(t.window>>32))
		} else {
			value := uint64(b.load(0)) | uint64(b.load(4))<<32
			if t.window != value {
				t.signal(t.foreground, 28)
			}
			t.window = value
		}
		return 0
	case 0x540f, 0x5410, 0x5429: // TIOCGPGRP, TIOCSPGRP, TIOCGSID
		if size < 4 {
			return fault
		}
		if t.session == 0 || t.session != p[25] {
			return notTTY
		}
		if req == 0x540f {
			b.store(0, uint32(t.foreground))
		} else if req == 0x5429 {
			b.store(0, uint32(t.session))
		} else {
			group := b.load(0)
			if group == 0 || int32(group) < 0 {
				return invalid
			}
			t.foreground = uint64(group)
		}
		return 0
	case 0x5411, 0x541b, 0x5424: // TIOCOUTQ, FIONREAD and TIOCGETD
		if size < 4 {
			return fault
		}
		value := uint32(0)
		if req == 0x541b {
			t.pump(g)
			if t.complete || t.local&icanon == 0 {
				value = uint32(t.end - t.start)
			}
		}
		b.store(0, value)
		return 0
	}
	return notTTY
}

func (t *terminal) flush(g uint64) {
	t.discard()
	for j := 0; j < 65; j++ {
		t.deadline[j] = 0
	}
	if t.virtual {
		t.inbound = fifo{}
		return
	}
	for j := 0; j < inputSize; j++ {
		if t.receive(g, uint64(inputSize-j)) > 255 {
			break
		}
	}
}
