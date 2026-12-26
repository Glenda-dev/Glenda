package guest

// Each reference here is an open description, including a blocked open.
// Inode references in unix-files prevent unlink and recreation from binding
// a new node to the old stream. The byte storage is the ordinary pipe ring.
func openFIFO(p *[512]uint64, node, side, nonblock uint64) uint64 {
	if node == 0 || side > 2 || nonblock > 1 {
		return invalid
	}
	var id uint64
	for i := 0; i < len(streams); i++ {
		s := &streams[i]
		if s.node == node && s.reader|s.writer != 0 {
			id = s.generation<<7 | uint64(i)
			break
		}
	}
	if side == 1 && nonblock != 0 && (id == 0 || streams[id&127].reader == 0) {
		return ^uint64(5) // ENXIO
	}
	if id == 0 {
		id = allocate()
		if int64(id) < 0 {
			return id
		}
		s := &streams[id&127]
		s.node, s.reader, s.writer = node, 0, 0
	}
	s := &streams[id&127]
	if side != 1 {
		s.reader++
		s.readSeq++
	}
	if side != 0 {
		s.writer++
		s.writeSeq++
	}
	// A peer can open and close before this thread next runs. Keep a
	// sequence, not a boolean readiness sample, for that rendezvous.
	p[8], p[9] = 0, 0
	if side == 0 && s.writer == 0 {
		p[8], p[9] = 1, s.writeSeq
	} else if side == 1 && s.reader == 0 {
		p[8], p[9] = 1, s.readSeq
	}
	return id
}
