package guest

import "unsafe"

// The monitor holds an exclusive VM run permit during this callback. All
// vCPUs are stopped. The carrier supplies acquire/release barriers on exit
// and reentry. Keep the 16-bit publication separate from the used element.
func (m *vm) mem(addr, n uint64) []byte { return data(m.ram+(addr-ramBase), n) }

type segment struct {
	addr, size uint64
	write      bool
}

type descriptorChain struct {
	segments [maxDepth]segment
	seen     [4]uint64
	count    int
	bytes    uint64
}

// One preallocated scratch area per serialized monitor. Clear a staging
// range before receiving provider data. No guest alias crosses the gate.
var chain descriptorChain
var staging [65536]byte
var netHeader [12]byte

func (m *vm) snapshot(index int, q *queue, head uint16) bool {
	c := &chain
	c.count = 0
	c.bytes = 0
	c.seen = [4]uint64{}
	for {
		if uint32(head) >= q.size || c.seen[head/64]&(1<<(head%64)) != 0 {
			return false
		}
		c.seen[head/64] |= 1 << (head % 64)
		p := scratch.desc[:]
		if !m.access(q.desc+uint64(head)*16, p[:], false) {
			return false
		}
		addr, n, flags := le64(p[:]), uint64(le32(p[8:])), le16(p[12:])
		if flags&^3 != 0 || !m.allowed(index, addr, n) || m.overlapsQueue(addr, n) || c.bytes+n > ramBytes {
			return false
		}
		for i := 0; i < c.count; i++ {
			prior := c.segments[i]
			if intersects(addr, n, prior.addr, prior.size) {
				return false
			}
		}
		write := flags&2 != 0
		if !write && c.count != 0 && c.segments[c.count-1].write {
			return false
		}
		c.segments[c.count] = segment{addr, n, write}
		c.count++
		c.bytes += n
		if flags&1 == 0 {
			return true
		}
		head = le16(p[14:])
	}
}

func (m *vm) transfer(offset uint64, buf []byte, write bool) bool {
	for i := 0; i < chain.count && len(buf) > 0; i++ {
		seg := chain.segments[i]
		if offset >= seg.size {
			offset -= seg.size
			continue
		}
		if seg.write != write {
			return false
		}
		n := min(seg.size-offset, uint64(len(buf)))
		addr := seg.addr + offset
		if !m.access(addr, buf[:n], write) {
			return false
		}
		buf = buf[n:]
		offset = 0
	}
	return len(buf) == 0
}

func (m *vm) io(op, n, offset uint64) uint64 {
	return call(m.gate, 0, op, uint64(uintptr(unsafe.Pointer(&staging[0]))), n, offset, 0)
}

func (m *vm) blockRequest() (uint32, bool) {
	c := &chain
	if c.count < 2 || c.segments[0].write || c.segments[0].size != 16 || !c.segments[c.count-1].write || c.segments[c.count-1].size != 1 {
		return 0, false
	}
	header := scratch.header[:]
	if !m.access(c.segments[0].addr, header[:], false) {
		return 0, false
	}
	op, sector := le32(header[:]), le64(header[8:])
	status := scratch.status[:]
	length := c.bytes - 17
	code := byte(0)
	done := uint64(0)
	m.copied = 0
	switch op {
	case 0, 1:
		if length == 0 || length%512 != 0 || length > m.capacity || sector > (m.capacity-length)/512 || op == 1 && m.readonly {
			code = 1
			break
		}
		for i := 1; i < c.count-1; i++ {
			if c.segments[i].write != (op == 0) {
				code = 1
				break
			}
		}
		for code == 0 && done < length {
			n := min(length-done, uint64(len(staging)))
			if op == 1 && !m.transfer(16+done, staging[:n], false) {
				return 0, false
			}
			if m.io(3+uint64(op), n, sector*512+done) != n {
				code = 1
				break
			}
			if op == 0 && !m.transfer(16+done, staging[:n], true) {
				if !m.stale {
					return 0, false
				}
				// The consumed bytes cannot be replayed on a new leaf.
				// The independent status loan may still report IOERR.
				code = 1
				done = m.copied
				break
			}
			done += n
		}
	case 4:
		if length != 0 || m.io(5, 0, 0) != 0 {
			code = 1
		}
	default:
		code = 2
	}
	status[0] = code
	if op != 0 {
		done = 0
	}
	return uint32(done) + 1, m.access(c.segments[c.count-1].addr, status[:], true)
}

// completed=false means either backpressure (ok=true) or reset required.
// A partial external write is never repeated as a fresh transaction.
func (m *vm) streamRequest(index, number int) (used uint32, completed, ok bool) {
	rx := number == 0
	c := &chain
	if c.segments[0].write != rx || c.segments[c.count-1].write != rx {
		return 0, false, false
	}
	header := uint64(0)
	op := uint64(1 + number)
	if index == network {
		header = 12
		op = uint64(6 + number)
		if c.bytes <= header {
			return 0, false, false
		}
	}
	if rx {
		n := min(c.bytes-header, uint64(len(staging)))
		got := m.io(op, n, 0)
		if got == 0 || int64(got) < 0 {
			return 0, false, true
		}
		if got > n || index == network && got > 1518 {
			return 0, false, false
		}
		if header != 0 {
			hdr := &netHeader
			clear(hdr[:])
			hdr[10] = 1
			if !m.transfer(0, hdr[:], true) {
				return 0, false, false
			}
		}
		if !m.transfer(header, staging[:got], true) {
			return 0, false, false
		}
		return uint32(got + header), true, true
	}
	if header != 0 {
		hdr := &netHeader
		clear(hdr[:])
		if c.bytes-header > 1518 || !m.transfer(0, hdr[:], false) || hdr[0]|hdr[1] != 0 {
			return 0, false, false
		}
	}
	for pos := header; pos < c.bytes; {
		n := min(c.bytes-pos, uint64(len(staging)))
		if !m.transfer(pos, staging[:n], false) {
			return 0, false, false
		}
		if m.io(op, n, 0) != n {
			return 0, false, false
		}
		pos += n
	}
	return 0, true, true
}

func (m *vm) pump(index, number int) {
	d := &m.devices[index]
	q := &d.queues[number]
	if !d.running() || !q.ready {
		return
	}
	m.stale = false
	pending := m.load16(q.avail+2) - q.cursor
	if m.stale || uint32(pending) > q.size {
		d.fail()
		m.signal(d)
		return
	}
	var seen [4]uint64
	for ; pending > 0; pending-- {
		slot := uint64(q.cursor) & uint64(q.size-1)
		head := m.load16(q.avail + 4 + 2*slot)
		if m.stale || m.fault || uint32(head) >= q.size || seen[head/64]&(1<<(head%64)) != 0 || !m.snapshot(index, q, head) || !m.pinRequest(q, head) {
			d.fail()
			m.signal(d)
			return
		}
		seen[head/64] |= 1 << (head % 64)
		var used uint32
		var ok bool
		if index == block {
			if m.deferred.hz != 0 && m.stageSector(q, head) {
				return
			}
			used, ok = m.blockRequest()
		} else {
			var completed bool
			if index >= tunnel {
				used, completed, ok = m.channelRequest(index, number)
			} else {
				used, completed, ok = m.streamRequest(index, number)
			}
			if ok && !completed {
				m.releaseRequest(q, false)
				return
			}
		}
		if !ok {
			m.releaseRequest(q, false)
			d.fail()
			m.signal(d)
			return
		}
		if !m.complete(q.used, slot, q.cursor+1, uint64(head)|uint64(used)<<32) || !m.releaseRequest(q, true) {
			d.fail()
			m.signal(d)
			return
		}
		q.cursor++
		if m.load16(q.avail)&1 == 0 {
			d.irq |= 1
			m.signal(d)
		}
	}
}
