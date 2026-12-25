package guest

const signalKind = 10

// The selection mask belongs to the open description. Signal queues belong
// to the reading task, including after fork or descriptor passing.
func (t *task) signalFD(fd, mask, flags, slot uint64) uint64 {
	if flags & ^uint64(closeExec|nonblock) != 0 {
		return invalid
	}
	if fd == ^uint64(0) {
		fd = t.free(0)
		if fd == tooMany {
			return fd
		}
		if rc := t.install(fd, signalKind, 0, flags|2, slot); rc != fd {
			return rc
		}
	} else if fd >= limit || t.files[fd].index == 0 {
		return badFD
	}
	o := &objects[t.files[fd].index]
	if o.kind != signalKind {
		return invalid
	}
	o.offset = mask &^ ((1 << 8) | (1 << 18))
	return fd
}

func (o *description) readSignals(p *page, count uint64) uint64 {
	if count < 128 {
		return invalid
	}
	buf := p.data()
	var n uint64
	for n+128 <= count {
		sig := call(p[0], 8, 21, 0, o.offset, 1, 0)
		if int64(sig) <= 0 {
			if n != 0 {
				break
			}
			if sig == 0 {
				return wouldBlock
			}
			return sig
		}
		for i := uint64(0); i < 128; i += 8 {
			buf.store64(n+i, 0)
		}
		// Linux signalfd_siginfo, fixed size on all supported LP64 targets.
		buf.store64(n, sig)
		buf.store64(n+8, p[10]|p[8]<<32)
		buf.store64(n+16, p[9])
		buf.store64(n+40, p[11])
		n += 128
	}
	return n
}
