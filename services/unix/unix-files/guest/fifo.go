package guest

// An interrupted blocking open has no visible fd. Hold the inode and the
// endpoint by thread slot, including when the descriptor table is shared.
const (
	resumeFIFO = uint64(1 << 63)
	cancelFIFO = uint64(1 << 62)
	waitFIFO   = ^uint64(511)
)

type rendezvous struct{ id, node, flags, seq uint64 }

var opening [65]rendezvous

func (p *page) closeStream(id, node, flags uint64) uint64 {
	if node != 0 {
		if rc := p.reference(22, node); int64(rc) < 0 {
			return rc
		}
	}
	return p.ipc(4, id, flags&3, 0)
}
func (p *page) cancelFIFO(slot uint64) uint64 {
	r := opening[slot]
	if r.id == 0 {
		return 0
	}
	if rc := p.closeStream(r.id, r.node, r.flags); int64(rc) < 0 {
		return rc
	}
	opening[slot] = rendezvous{}
	return 0
}
func (t *task) openFIFO(p *page, slot, fd, node, flags uint64) uint64 {
	if opening[slot].id != 0 {
		return busy
	}
	if rc := p.reference(21, node); int64(rc) < 0 {
		return rc
	}
	id := p.ipc(9, node, flags&3, (flags&nonblock)>>11)
	if int64(id) < 0 {
		if rc := p.reference(22, node); int64(rc) < 0 {
			return rc
		}
		return id
	}
	r := rendezvous{id: id, node: node, flags: flags}
	if p[8] != 0 {
		r.seq = p[9]
		if flags&nonblock == 0 {
			opening[slot] = r
			return waitFIFO
		}
		// Retain the initial writer generation for POLLHUP suppression.
		return t.installFIFO(p, fd, r, r.seq+1)
	}
	return t.installFIFO(p, fd, r, 0)
}
func (t *task) resumeFIFO(p *page, slot uint64) uint64 {
	r := opening[slot]
	if r.id == 0 {
		return invalid
	}
	ready := p.ipc(10, r.id, r.flags&3, r.seq)
	if ready == 0 {
		return waitFIFO
	}
	if int64(ready) < 0 {
		p.cancelFIFO(slot)
		return ready
	}
	opening[slot] = rendezvous{}
	return t.installFIFO(p, t.free(0), r, 0)
}
func (t *task) installFIFO(p *page, fd uint64, r rendezvous, initial uint64) uint64 {
	if fd < limit {
		fd = t.install(fd, pipe, r.id, r.flags, p[21])
		if fd < limit {
			o := &objects[t.files[fd].index]
			o.pathNode, o.offset = r.node, initial
			return fd
		}
	}
	if rc := p.closeStream(r.id, r.node, r.flags); int64(rc) < 0 {
		return rc
	}
	return fd
}
