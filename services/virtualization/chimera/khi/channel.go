package khi

import (
	"sync/atomic"
	"unsafe"
)

// ChannelMemory is a host-owned pin. Bytes must map the exact published
// region, remain stable and coherent until drain, and not alias other pins.
type ChannelMemory struct {
	Region Region
	Bytes  []byte
}

// Channel owns the two split cursors of one binding. Calls are nonblocking.
// A provider must release the pins only after DeviceState drain.
type Channel struct {
	host    *Host
	id, gen uint64
	memory  []ChannelMemory
	cursor  [2]uint16
	serial  uint64
	calls   map[uint64]pendingCall
	tokens  map[uint64]grantToken
	proxy   bool
}

func (c *Channel) view(s span, kind uint32) []byte {
	if !s.valid() {
		return nil
	}
	for _, m := range c.memory {
		r := m.Region
		if r.Kind == kind && s.base >= r.Base && s.base+s.size <= r.Base+r.Bytes {
			off := s.base - r.Base
			return m.Bytes[off : off+s.size]
		}
	}
	return nil
}

// BindChannel binds a single consumer after QueueSet and activation. The
// guest may already have published avail entries. Used must start at zero.
func (h *Host) BindChannel(id, gen uint64, pins []ChannelMemory) (*Channel, Status) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if s := h.checkQueue(id, gen, 0, 1); s != OK {
		return nil, s
	}
	d := h.devices[id-1]
	if d.Transport != 3 {
		return nil, Unsupported
	}
	if d.bound {
		return nil, Busy
	}
	if len(pins) != len(d.Data) {
		return nil, Denied
	}
	for i, m := range pins {
		if m.Region != d.Data[i] || uint64(len(m.Bytes)) != m.Region.Bytes || uintptr(unsafe.Pointer(&m.Bytes[0]))%8 != 0 {
			return nil, Denied
		}
	}
	c := &Channel{host: h, id: id, gen: gen, memory: append([]ChannelMemory(nil), pins...)}
	for _, q := range d.queues {
		used := c.view(q.spans()[2], 4)
		if len(used) < 4 || atomic.LoadUint32(header(used)) != 0 {
			return nil, Invalid
		}
	}
	if d.Type == 2 {
		c.calls = make(map[uint64]pendingCall)
		c.tokens = map[uint64]grantToken{1: {active: true}}
	}
	d.bound = true
	return c, OK
}

// Receive takes an entire guest TX chain into private storage. Insufficient
// space returns Again without consuming a descriptor. Send writes at most
// one RX chain. A zero-length Send is EOF after CloseSend.
func (c *Channel) Receive(dst []byte) (int, Status) { return c.transfer(1, dst) }
func (c *Channel) Send(src []byte) (int, Status)    { return c.transfer(0, src) }

// CloseSend follows the last accepted byte. Subsequent Send(nil) completes
// posted receive buffers with zero length.
func (c *Channel) CloseSend() Status {
	h := c.host
	h.mu.Lock()
	defer h.mu.Unlock()
	if s := h.checkQueue(c.id, c.gen, 0, 1); s != OK {
		return s
	}
	d := h.devices[c.id-1]
	if d.Type != 1 {
		return Unsupported
	}
	if d.Config[8]&1 != 0 {
		return OK
	}
	if d.configGen == ^uint64(0) || d.irqSeq == ^uint64(0) {
		d.state = isolated
		return Isolated
	}
	d.Config[8] |= 1
	d.configGen++
	d.causes |= 2
	d.irqSeq++
	h.post(0, DeviceEvent|ChannelEvent, true)
	return OK
}

func (c *Channel) transfer(index uint64, data []byte) (int, Status) {
	h := c.host
	h.mu.Lock()
	defer h.mu.Unlock()
	if s := h.checkQueue(c.id, c.gen, index, 1); s != OK {
		return 0, s
	}
	d := h.devices[c.id-1]
	if d.Type != 1 {
		return 0, Unsupported
	}
	return c.copyChain(d, index, data)
}

func (c *Channel) copyChain(d *device, index uint64, data []byte) (int, Status) {
	if d.Config[8]&(1<<index) != 0 {
		if index == 1 || len(data) != 0 {
			return 0, Closed
		}
	} else if len(data) == 0 {
		return 0, Again
	}
	if d.irqSeq == ^uint64(0) {
		d.state = isolated
		return 0, Isolated
	}
	q := d.queues[index]
	areas := q.spans()
	desc, avail, used := c.view(areas[0], 3), c.view(areas[1], 3), c.view(areas[2], 4)
	pos := c.cursor[index]
	// Avail is aligned to 2 bytes. Acquire the containing word only when
	// naturally aligned, otherwise acquire two bytes via an aligned snapshot.
	v := loadAvail(avail)
	count := uint16(v>>16) - pos
	if uint16(v) != 0 || uint64(count) > q.Depth {
		d.state = isolated
		return 0, Isolated
	}
	if count == 0 {
		return 0, Again
	}
	slot := int(pos % uint16(q.Depth))
	head := le.Uint16(avail[4+2*slot:])
	chain, n, s := c.snapshot(d, index, desc, head)
	if s != OK {
		d.state = isolated
		return 0, s
	}
	if d.Type == 2 && index == 0 && n < int(128+le.Uint64(d.Config[16:])) {
		d.state = isolated
		return 0, Invalid
	}
	if index == 1 && len(data) < n {
		if d.Type == 2 {
			return 0, Invalid
		}
		return 0, Again
	}
	copied := 0
	for _, buf := range chain {
		if index == 0 {
			copied += copy(buf, data[copied:])
		} else {
			copied += copy(data[copied:], buf)
		}
	}
	entry := uint64(head)
	if index == 0 {
		entry |= uint64(copied) << 32
	}
	le.PutUint64(used[4+8*slot:], entry)
	c.cursor[index]++
	atomic.StoreUint32(header(used), uint32(c.cursor[index])<<16)
	d.causes |= 1
	d.irqSeq++
	c.host.post(0, DeviceEvent|ChannelEvent, true)
	return copied, OK
}

func loadAvail(p []byte) uint32 {
	if uintptr(unsafe.Pointer(&p[0]))%4 == 0 {
		return atomic.LoadUint32(header(p))
	}
	idx := atomic.LoadUint32(header(p[2:]))
	return idx<<16 | uint32(le.Uint16(p))
}

func (c *Channel) snapshot(d *device, index uint64, desc []byte, head uint16) ([][]byte, int, Status) {
	q := d.queues[index]
	var visited [256]bool
	var buffers [][]byte
	var ranges []span
	total := 0
	limit := uint64(65536)
	if d.Type == 2 {
		limit += 128
	}
	for {
		if uint64(head) >= q.Depth || visited[head] {
			return nil, 0, Invalid
		}
		visited[head] = true
		p := [16]byte(desc[int(head)*16:])
		flags := le.Uint16(p[12:])
		if flags&^1 != uint16((1-index)*2) {
			return nil, 0, Denied
		}
		s := span{le.Uint64(p[:]), uint64(le.Uint32(p[8:]))}
		if !s.valid() || s.size > limit-uint64(total) {
			return nil, 0, Invalid
		}
		for _, queue := range d.queues {
			for _, area := range queue.spans() {
				if s.intersects(area) {
					return nil, 0, Denied
				}
			}
		}
		for _, prior := range ranges {
			if s.intersects(prior) {
				return nil, 0, Invalid
			}
		}
		buf := c.view(s, uint32(4-index))
		if buf == nil {
			return nil, 0, Denied
		}
		total += len(buf)
		buffers = append(buffers, buf)
		ranges = append(ranges, s)
		if flags&1 == 0 {
			return buffers, total, OK
		}
		head = le.Uint16(p[14:])
	}
}
