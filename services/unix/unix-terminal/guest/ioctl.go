package guest

// The two guest targets use the 36-byte generic termios ABI, with four
// flag words, one line byte and 19 control bytes. Only N_TTY is supported.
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
	case 0x5401, 0x5402, 0x5403, 0x5404:
		if size < 36 {
			return fault
		}
		if req == 0x5401 {
			b.store(0, t.input)
			b.store(4, t.output)
			b.store(8, t.control)
			b.store(12, t.local)
			b.put(16, 0)
			for j := uint64(0); j < 19; j++ {
				b.put(17+j, t.cc[j])
			}
			return 0
		}
		if b.get(16) != 0 {
			return invalid
		}
		if req == 0x5404 {
			t.flush(g)
		}
		old := t.local
		t.input = b.load(0)
		t.output = b.load(4)
		t.control = b.load(8)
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
