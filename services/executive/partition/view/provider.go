// Package view implements the boot partition's read-only Chimera directory.
// Only the supervisor can install a snapshot. The view never conveys the
// right to use a device, and does not disclose RAM or device addresses.
package view

const (
	Invalid  = 1
	Denied   = 2
	Stale    = 4
	Closed   = 7
	Conflict = 8
)

// Provider belongs to the serialized carrier. Each binding represents one
// approved branch. Closing it does not close the underlying devices.
type Provider struct {
	reader, child                                          uint64
	released                                               bool
	owner, session, version, view, partition, volume, mask uint64
	closed                                                 bool
}

// Dispatch uses the supervisor's private 32-word mailbox. On the public
// path only the arguments to next originate in the request payload. The
// session and principal always come from protected endpoint metadata.
func (p *Provider) Dispatch(w *[32]uint64) uint64 {
	for i := 8; i < 32; i++ {
		w[i] = 0
	}
	if w[0] == 0 {
		return p.install(w)
	}
	// Private operation 4 delegates one read-only client. The supervisor
	// supplies both protected identities. It never renews a closed branch.
	parent := w[1] == p.owner && w[2] == p.session
	child := p.reader != 0 && w[1] == p.reader && w[2] == p.child
	if p.version == 0 || (!parent && !child) {
		return Denied
	}
	if p.closed || child && p.released {
		return Closed
	}
	if w[0] == 4 {
		if !parent || p.reader != 0 || w[3] == 0 || w[3] == p.owner || w[4] == 0 || w[4] == p.session || w[5]|w[6]|w[7] != 0 {
			return Denied
		}
		p.reader, p.child = w[3], w[4]
		return 0
	}
	if w[5]|w[6]|w[7] != 0 || w[0] != 2 && w[3]|w[4] != 0 {
		return Invalid
	}
	switch w[0] {
	case 1:
		w[8], w[9], w[10] = p.view, p.version, p.partition
		for bits := p.mask; bits != 0; bits &= bits - 1 {
			w[11]++
		}
	case 2:
		if w[3] != p.version {
			return Stale
		}
		for id := uint64(1); id <= 3; id++ {
			if id <= w[4] || p.mask&(1<<(id-1)) == 0 {
				continue
			}
			w[8], w[9], w[10] = id, p.version, id
			switch id {
			case 1:
				w[11] = p.volume
				name(w, "virtio-blk")
			case 2:
				name(w, "virtio-net")
			case 3:
				name(w, "console")
			}
			break
		}
	case 3:
		if child {
			p.released = true
		} else {
			p.closed = true
		}
	default:
		return Invalid
	}
	return 0
}
func name(w *[32]uint64, text string) {
	for i := 0; i < len(text); i++ {
		w[12+i/8] |= uint64(text[i]) << uint(8*(i%8))
	}
}

// Operation zero is private to the supervisor. An update can only replace
// the approved snapshot within this session and must advance its version.
func (p *Provider) install(w *[32]uint64) uint64 {
	if w[1] == 0 || w[2] == 0 || w[3] == 0 || w[4] == 0 || w[5] == 0 || w[7]&^uint64(7) != 0 || w[7]&1 == 0 && w[6] != 0 {
		return Invalid
	}
	if p.version != 0 {
		if w[1] != p.owner || w[2] != p.session || w[4] != p.view || w[5] != p.partition {
			return Denied
		}
		if p.closed {
			return Closed
		}
		if w[3] < p.version {
			return Stale
		}
		if w[3] == p.version && (p.volume != w[6] || p.mask != w[7]) {
			return Conflict
		}
	}
	p.owner, p.session, p.version, p.view, p.partition, p.volume, p.mask = w[1], w[2], w[3], w[4], w[5], w[6], w[7]
	return 0
}
