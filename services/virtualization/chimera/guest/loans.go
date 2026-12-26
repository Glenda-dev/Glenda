package guest

import "unsafe"

// Synchronous, bounded requests to the root owner. Ring references live
// until a reset, while the one data loan lives through used.idx release.
// No token here is a physical address or a guest-provided service handle.
func (m *vm) loan(q *queue, op, a, b, c, d uint64) bool {
	if !m.loans {
		return true
	}
	for i, v := range [8]uint64{op, q.binding, q.generation, a, b, c, d, 0} {
		store64(bounce[i*8:], v)
	}
	return call(m.gate, 0, 10, uint64(uintptr(unsafe.Pointer(&bounce[0]))), 64, 0, 0) == 64
}

func (m *vm) pinQueue(q *queue, index, number int) bool {
	if !m.loans {
		return true
	}
	if m.last == ^uint64(0) {
		return false
	}
	m.last++
	q.binding = uint64(1 + index*2 + number)
	q.generation = m.last
	return m.loan(q, 1, uint64(q.size), q.desc, q.avail, q.used)
}

func (m *vm) pinRequest(q *queue, head uint16) bool {
	if !m.loans {
		return true
	}
	if !m.loan(q, 2, uint64(chain.count), uint64(head), uint64(q.cursor), 0) {
		return false
	}
	for i := 0; i < chain.count; i++ {
		seg := &chain.segments[i]
		var write uint64
		if seg.write {
			write = 1
		}
		if !m.loan(q, 3, seg.addr, seg.size, write, 0) {
			m.releaseRequest(q, false)
			return false
		}
	}
	if !m.loan(q, 4, 0, 0, 0, 0) {
		m.releaseRequest(q, false)
		return false
	}
	return true
}

func (m *vm) releaseRequest(q *queue, published bool) bool {
	var done uint64
	if published {
		done = 1
	}
	if !m.loan(q, 5, done, 0, 0, 0) {
		m.fault = true
		return false
	}
	return true
}
