package nginx

import w "glenda/services/management/wait"

// AF_UNIX socketpair has two anonymous peers and two independent queues.
// Nonblocking pairs can stay at the process authority across carrier moves.
func (a *authority) datagramPair(q operation) answer {
	if q.pid != a.cfg.Worker {
		return fail(denied)
	}
	typ := q.arg[1]
	if q.arg[0] != 1 || typ&^0x80000 != nonblock|2 || q.arg[2] != 0 || q.limit != 8 || len(q.in) != 0 {
		return fail(invalid)
	}
	if len(a.fds) > 62 {
		return fail(24)
	}
	left := &descriptor{kind: datagram, flags: uint32(typ)}
	right := &descriptor{kind: datagram, flags: uint32(typ)}
	for i, d := range []*descriptor{left, right} {
		ch, err := w.NewChannel(w.Datagram, ref(9, a.objects+uint64(i)+1), pipeCapacity, 0)
		if err != nil {
			return fail(invalid)
		}
		peer := right
		if d == right {
			peer = left
		}
		d.end = &queueEnd{owner: q.pid, queue: ch, peer: peer}
	}
	l, r := a.install(left), a.install(right)
	a.cfg.Log("GLENDA:WEB dgram pair pid=%d left=%d right=%d", q.pid, left.object, right.object)
	return answer{out: le.AppendUint32(le.AppendUint32(nil, uint32(l.value)), uint32(r.value))}
}

func (d *descriptor) packetReady(mask uint32) uint32 {
	read, _ := d.end.queue.PacketReady()
	_, write := d.end.peer.end.queue.PacketReady()
	var bits uint32
	if read {
		bits |= mask & 1
	}
	if write {
		bits |= mask & 4
	}
	if d.end.peer.closed {
		bits |= 8
	}
	return bits
}

func (d *descriptor) writePacket(data []byte) answer {
	if len(data) > pipeCapacity {
		return fail(90)
	}
	peer := d.end.peer
	if peer.closed {
		return fail(111)
	}
	if peer.end.queue.Offer(data, nil) != nil {
		return fail(again)
	}
	peer.edge++
	return ok(uint64(len(data)))
}

func (a *authority) readPacket(d *descriptor, limit uint32, flags uint64) answer {
	if flags&^0x62 != 0 {
		return fail(unsupported)
	}
	peek := flags&2 != 0
	m, size, err := d.end.queue.ReceivePacket(int(limit), peek)
	if err != nil {
		return fail(again)
	}
	if !peek {
		d.end.peer.edge++
	}
	n := len(m.Bytes)
	if flags&32 != 0 {
		n = size
	}
	a.cfg.Log("GLENDA:WEB dgram recv object=%d size=%d copied=%d result=%d peek=%t", d.object, size, len(m.Bytes), n, peek)
	return answer{value: uint64(n), out: m.Bytes}
}
