package guest

// The signed delayed-read profile retains one completed sector in private
// storage. Queue ownership lasts through used publication or explicit reset.
// No host pointer or RAM slice crosses a provider callback.
type deferredBlock struct {
	hz, deadline, generation uint64
	queue                    queue
	head                     uint16
	payload, status          uint64
	data                     [512]byte
	published, dropped       uint32
}

func (m *vm) stageSector(q *queue, head uint16) bool {
	r := &m.deferred
	c := &chain
	if r.hz == 0 || r.generation != 0 || m.loans || c.count != 3 ||
		c.segments[0].write || c.segments[0].size != 16 ||
		!c.segments[1].write || c.segments[1].size != 512 ||
		!c.segments[2].write || c.segments[2].size != 1 ||
		m.load16(q.avail)&1 == 0 {
		return false
	}
	h := scratch.header[:]
	if !m.access(c.segments[0].addr, h, false) || le64(h) != 0 {
		return false
	}
	sector := le64(h[8:])
	if sector >= m.capacity/512 || m.kh.now >= ^uint64(0)-r.hz {
		return false
	}
	r.queue = *q
	r.generation = m.devices[block].binding
	r.deadline = m.kh.now + r.hz
	r.head = head
	r.payload, r.status = c.segments[1].addr, c.segments[2].addr
	if m.io(3, 512, sector*512) != 512 {
		m.fault = true
		return true
	}
	copy(r.data[:], staging[:512])
	return true
}

// Erase borrowed GPAs at revocation. A callback may still arrive carrying
// its old generation and buffered result. It can only consume its receipt.
func (r *deferredBlock) unpin() {
	r.queue = queue{}
	r.payload, r.status = 0, 0
}

func (m *vm) finishSector() {
	r := &m.deferred
	if r.generation == 0 {
		return
	}
	if !m.settleResets(true) {
		m.fault = true
		return
	}
	d := &m.devices[block]
	q := &d.queues[0]
	if r.generation != d.binding || !d.running() || !q.ready || !r.queue.ready {
		if r.dropped == ^uint32(0) {
			m.fault = true
			return
		}
		r.dropped++
	} else {
		if r.published == ^uint32(0) || q.cursor != r.queue.cursor ||
			q.desc != r.queue.desc || q.avail != r.queue.avail || q.used != r.queue.used ||
			q.size != r.queue.size || q.generation != r.queue.generation ||
			m.overlapsQueue(r.payload, 512) || m.overlapsQueue(r.status, 1) {
			m.fault = true
			return
		}
		slot := uint64(q.cursor) & uint64(q.size-1)
		scratch.status[0] = 0
		if !m.access(r.payload, r.data[:], true) ||
			!m.access(r.status, scratch.status[:], true) ||
			!m.complete(q.used, slot, q.cursor+1, uint64(r.head)|513<<32) {
			m.fault = true
			return
		}
		q.cursor++
		r.published++
		if m.load16(q.avail)&1 == 0 {
			d.irq |= 1
			m.signal(d)
		}
	}
	clear(r.data[:])
	r.generation = 0
	r.unpin()
}
