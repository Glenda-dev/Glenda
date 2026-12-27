package wait

import (
	"bytes"
	"glenda/services/management/control"
)

// ReceivePacket selects at most one unclaimed packet. The returned length
// describes the original packet even when no payload byte fits in the buffer.
// A nil error and zero length still represent a selected packet.
func (q *Channel) ReceivePacket(limit int, peek bool) (Message, int, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.kind != Datagram || limit < 0 {
		return Message{}, 0, Invalid
	}
	if len(q.readQ) != 0 || len(q.packets) == 0 {
		return Message{}, 0, control.ErrAgain
	}
	m := q.packets[0]
	size := len(m.Bytes)
	out := Message{Bytes: bytes.Clone(m.Bytes[:min(size, limit)]), Address: bytes.Clone(m.Address)}
	if !peek {
		q.consume(size)
	}
	return out, size, nil
}

// A zero-length packet occupies a queue entry and is readable.
func (q *Channel) PacketReady() (readable, writable bool) {
	q.mu.Lock()
	defer q.mu.Unlock()
	return q.kind == Datagram && len(q.packets) > 0 && len(q.readQ) == 0,
		q.kind == Datagram && q.readers != 0 && q.writers != 0 && len(q.writeQ) == 0 && q.space() > 0 && len(q.packets) < q.capacity
}
