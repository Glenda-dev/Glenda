package khi

import "math"

const (
	discovered uint64 = iota + 1
	negotiated
	active
	draining
	removed
	isolated
)

// DeviceSpec describes an approved virtual device or channel. The provider
// pins each dedicated data range for this binding until drain completes.
// Physical devices are unavailable without a provider-backed isolation path.
type DeviceSpec struct {
	Type, Transport, Queues, Advertised uint64
	Config                              []byte
	Data                                []Region
}

type Queue struct {
	Depth, Desc, Avail, Used, Generation uint64
}

type device struct {
	bound bool
	DeviceSpec
	id, gen, configGen, state, causes, irqSeq, features uint64
	queues                                              []Queue
}

func (d *device) required() uint64 {
	if d.Transport == 3 {
		return 1 << (5 + d.Type)
	}
	return 0
}

// Attach accepts host-provided authority only. Guest numbers cannot create
// bindings. Initial devices are part of the boot catalog snapshot.
func (h *Host) Attach(spec DeviceSpec) (uint64, Status) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.closed {
		return 0, Closed
	}
	if spec.Transport != 1 && spec.Transport != 3 {
		return 0, Unsupported
	}
	if spec.Type == 0 || spec.Type > 3 || spec.Queues < 1 || spec.Queues > 256 || len(spec.Data) == 0 || len(spec.Data) > 256 {
		return 0, Invalid
	}
	if spec.Transport == 3 {
		if spec.Type > 2 || spec.Queues != 2 || spec.Advertised != 0 || len(spec.Config) != 32 || le.Uint64(spec.Config) == 0 {
			return 0, Invalid
		}
		flags := le.Uint64(spec.Config[8:])
		if flags > 3 || spec.Type == 2 && (flags != 0 || le.Uint64(spec.Config[16:]) > 65536 || le.Uint64(spec.Config[24:]) > 65536) {
			return 0, Invalid
		}
	}
	d := &device{DeviceSpec: spec, id: uint64(len(h.devices)) + 1, gen: 1, configGen: 1, state: discovered, irqSeq: 1, queues: make([]Queue, spec.Queues)}
	if d.required()&^h.boot.Offered != 0 {
		return 0, Unsupported
	}
	if h.selected != 0 {
		if h.selected&16 == 0 || d.required()&^h.selected != 0 {
			return 0, Unsupported
		}
		if h.boot.CatalogGen == math.MaxUint64 {
			return 0, NoResource
		}
	}
	for i, r := range spec.Data {
		s := span{r.Base, r.Bytes}
		if !s.valid() || r.Kind != 3 && r.Kind != 4 || r.Base%page != 0 || r.Bytes%page != 0 {
			return 0, Invalid
		}
		matched := false
		for _, m := range h.boot.Regions {
			if m.Generation == r.Generation && m.Kind == r.Kind && m.Access == r.Access && m.Base <= r.Base && m.Base+m.Bytes >= r.Base+r.Bytes {
				matched = true
				break
			}
		}
		if !matched {
			return 0, Denied
		}
		for _, a := range h.boot.reserved() {
			a.size = (a.size + page - 1) &^ (page - 1)
			if a.size != 0 && s.intersects(a) {
				return 0, Denied
			}
		}
		for _, prior := range spec.Data[:i] {
			if s.intersects(span{prior.Base, prior.Bytes}) {
				return 0, Invalid
			}
		}
		for _, prior := range h.devices {
			if prior.state == removed {
				continue
			}
			for _, a := range prior.Data {
				if s.intersects(span{a.Base, a.Bytes}) {
					return 0, Busy
				}
			}
		}
	}
	d.Config = append([]byte(nil), spec.Config...)
	d.Data = append([]Region(nil), spec.Data...)
	h.devices = append(h.devices, d)
	if h.selected != 0 {
		h.catalogChanged()
	}
	return d.id, OK
}

func (h *Host) catalogChanged() {
	h.boot.CatalogGen++
	for i := range h.cpus {
		h.post(uint64(i), 0, false)
	}
	h.post(0, CatalogEvent, true)
}

func (d *device) info() Result { return result(OK, d.state, d.configGen, d.causes, d.irqSeq, d.gen) }

func (q Queue) spans() [3]span {
	return [3]span{{q.Desc, 16 * q.Depth}, {q.Avail, 4 + 2*q.Depth}, {q.Used, 4 + 8*q.Depth}}
}

func (d *device) set(p [4]uint64) Result {
	index, n := p[0]&math.MaxUint32, p[0]>>32
	if index >= d.Queues || n < 2 || n > 256 || n&(n-1) != 0 || p[1]%16 != 0 || p[2]%2 != 0 || p[3]%4 != 0 {
		return result(Invalid)
	}
	if d.state != negotiated || d.queues[index].Depth != 0 {
		return result(Busy)
	}
	q := Queue{n, p[1], p[2], p[3], 1}
	areas := q.spans()
	for i, s := range areas {
		if !s.valid() {
			return result(Invalid)
		}
		allowed := false
		for _, r := range d.Data {
			if (i == 2) == (r.Kind == 4) && s.base >= r.Base && s.base+s.size <= r.Base+r.Bytes {
				allowed = true
				break
			}
		}
		if !allowed {
			return result(Denied)
		}
		for _, a := range areas[:i] {
			if s.intersects(a) {
				return result(Invalid)
			}
		}
		for _, prior := range d.queues {
			if prior.Depth == 0 {
				continue
			}
			for _, a := range prior.spans() {
				if s.intersects(a) {
					return result(Busy)
				}
			}
		}
	}
	d.queues[index] = q
	return result(OK, q.Generation)
}

func (h *Host) deviceCommand(r Request) Result {
	if r.Op >= RegionQuery {
		return result(Unsupported)
	}
	if r.Target == 0 || r.Target > uint64(len(h.devices)) {
		return result(Denied)
	}
	d := h.devices[r.Target-1]
	if d.required()&^h.selected != 0 {
		return result(Unsupported)
	}
	if d.gen != r.Gen || d.state == removed {
		return result(Stale)
	}
	a, b := r.P[0], r.P[1]
	if r.Op == DeviceState && a == 0 {
		return d.info()
	}
	if d.state >= draining {
		return result(Closed)
	}
	switch r.Op {
	case DeviceInfo:
		if a%32 != 0 || a > uint64(len(d.Config)) {
			return result(Invalid)
		}
		var block [32]byte
		n := copy(block[:], d.Config[a:])
		return result(OK, d.configGen, uint64(n), le.Uint64(block[:]), le.Uint64(block[8:]), le.Uint64(block[16:]), le.Uint64(block[24:]))
	case Features:
		if d.state != discovered {
			return result(Busy)
		}
		if a&^d.Advertised != 0 {
			return result(Unsupported)
		}
		d.features = a
		d.state = negotiated
		return result(OK, a)
	case QueueSet:
		return d.set(r.P)
	case DeviceState:
		switch a {
		case 1:
			if d.state != negotiated {
				return result(Busy)
			}
			for _, q := range d.queues {
				if q.Depth == 0 {
					return result(Busy)
				}
			}
			d.state = active
			return d.info()
		case 2, 3:
			if d.gen == math.MaxUint64 || h.boot.CatalogGen == math.MaxUint64 {
				return result(NoResource)
			}
			res := h.reserve(r)
			if res.Status == Pending {
				d.state = draining
			}
			return res
		}
	case DeviceAck:
		if b > 3 {
			return result(Invalid)
		}
		if a == d.irqSeq {
			d.causes &^= b
		}
		return result(OK, d.causes, d.irqSeq)
	}
	return result(Invalid)
}

func (h *Host) finishDrain(r Request, s Status) Result {
	d := h.devices[r.Target-1]
	if s != OK {
		d.state = isolated
		return result(s)
	}
	if h.boot.CatalogGen == math.MaxUint64 {
		d.state = isolated
		return result(Isolated)
	}
	d.causes = 0
	d.features = 0
	clear(d.queues)
	d.bound = false
	if r.P[0] == 3 {
		d.state = removed
	} else {
		d.state = discovered
		d.gen++
		d.configGen = 1
		d.irqSeq = 1
	}
	h.catalogChanged()
	return d.info()
}

func (h *Host) checkQueue(id, gen, index, qgen uint64) Status {
	if h.closed {
		return Closed
	}
	if h.selected == 0 || id == 0 || id > uint64(len(h.devices)) {
		return Denied
	}
	d := h.devices[id-1]
	if d.gen != gen {
		return Stale
	}
	if d.state != active {
		return Closed
	}
	if index >= d.Queues {
		return Invalid
	}
	if d.queues[index].Generation != qgen {
		return Stale
	}
	return OK
}

// LookupQueue returns a snapshot. The provider must retain the binding while
// in use, revalidate on admission and drain users before Settle.
func (h *Host) LookupQueue(id, gen, index, qgen uint64) (Queue, Status) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if s := h.checkQueue(id, gen, index, qgen); s != OK {
		return Queue{}, s
	}
	return h.devices[id-1].queues[index], OK
}

// Completed is called only after publishing used.idx on this device queue.
func (h *Host) Completed(id, gen, index, qgen uint64) Status {
	h.mu.Lock()
	defer h.mu.Unlock()
	if s := h.checkQueue(id, gen, index, qgen); s != OK {
		return s
	}
	d := h.devices[id-1]
	if d.irqSeq == math.MaxUint64 {
		d.state = isolated
		return Isolated
	}
	d.irqSeq++
	d.causes |= 1
	mask := DeviceEvent
	if d.Transport == 3 {
		mask |= ChannelEvent
	}
	h.post(0, mask, true)
	return OK
}
