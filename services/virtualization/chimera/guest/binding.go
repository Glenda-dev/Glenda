package guest

// The approved one-CPU profile dedicates one MiB per device within the
// 4 MiB data reservation below KHB1. The image adapter must exclude these
// ranges from its ordinary allocator and application mappings.
const dataBase = 0x5f800000
const dataExtent = 0x100000

func (m *vm) allowed(index int, addr, n uint64) bool {
	if !inRAM(addr, n) {
		return false
	}
	if m.kh.backend == 0 {
		return true
	}
	if index >= tunnel {
		base := uint64(dataBase + tunnel*dataExtent + (index-tunnel)*channelExtent)
		return index < len(m.devices) && addr >= base && n > 0 && addr+n <= base+channelExtent
	}
	base := uint64(dataBase + index*dataExtent)
	return addr >= base && addr+n <= base+dataExtent
}

func (m *vm) selected(index int) bool {
	if index == tunnel {
		return m.kh.selected&khTunnel != 0
	}
	if index > tunnel {
		return m.kh.selected&khTyped != 0
	}
	return true
}

func (m *vm) deviceNext(after uint64, out []byte) int64 {
	for index := range m.devices {
		d := &m.devices[index]
		id := uint64(index + 1)
		if !m.selected(index) || id <= after || d.binding == 0 || d.state == 5 {
			continue
		}
		if index >= tunnel {
			kind := uint64(2)
			if index == tunnel {
				kind = 1
			}
			words(out, id, d.binding, kind, 3)
		} else {
			words(out, id, d.binding, uint64(3-index), 1)
		}
		store64(out[32:], uint64(queueCount(index)))
		store64(out[40:], m.advertised(index))
		break
	}
	return 0
}

func (m *vm) deviceCommand(op uint32, seq, id, gen, a, b, c, e uint64, out []byte) int64 {
	if id == 0 || id > uint64(len(m.devices)) {
		return -3
	}
	index := int(id - 1)
	if !m.selected(index) {
		return -1
	}
	d := &m.devices[index]
	if d.binding == 0 || d.state == 5 || gen != d.binding {
		return -4
	}
	if op != 5 && (c|e != 0 || op != 7 && b != 0) {
		return -2
	}
	if d.state >= 4 && (op != 6 || a != 0) {
		return -8
	}
	switch op {
	case 3:
		if a%32 != 0 {
			return -2
		}
		store64(out, 1)
		if a == 0 {
			switch index {
			case tunnel, files, agent:
				store64(out[8:], 32)
				limit := uint64(channelLimit)
				if index == tunnel {
					limit = 65536
				}
				words(out[16:], d.binding, 0, limit, limit)
			case block:
				store64(out[8:], 8)
				store64(out[16:], m.capacity/512)
			case network:
				store64(out[8:], 6)
				store64(out[16:], 0x0100004c4702)
			}
		}
	case 4:
		if d.state != 1 {
			return -5
		}
		if a&^m.advertised(index) != 0 || index < tunnel && a&versionOne == 0 {
			return -1
		}
		d.state = 2
		d.features = a
		store64(out, a)
	case 5:
		n, i := uint32(a>>32), uint32(a)
		if i >= queueCount(index) {
			return -2
		}
		if d.state != 2 || d.queues[i].ready {
			return -5
		}
		q := queue{size: n, desc: b, avail: c, used: e}
		if !m.validQueue(index, &q) {
			return -2
		}
		q.ready = true
		d.queues[i] = q
		store64(out, 1)
	case 6:
		switch a {
		case 0:
		case 1:
			if d.state != 2 {
				return -5
			}
			for i := uint32(0); i < queueCount(index); i++ {
				if !d.queues[i].ready {
					return -5
				}
			}
			d.state = 3
			d.status = 15
		case 2, 3:
			if index >= tunnel || a == 3 && m.kh.selected&khCatalog == 0 {
				return -1
			}
			return m.deferReset(seq, id, a, out)
		default:
			return -2
		}
		words(out, d.state, 1, uint64(d.irq), d.irqSeq)
		store64(out[32:], d.binding)
	case 7:
		if b > 3 {
			return -2
		}
		if a == d.irqSeq {
			d.irq &^= uint32(b)
		}
		store64(out, uint64(d.irq))
		store64(out[8:], d.irqSeq)
	default:
		return -1
	}
	return 0
}

func (m *vm) notifyDevice(id, gen, index, qgen uint64) int64 {
	if !m.kh.accepted || id == 0 || id > uint64(len(m.devices)) {
		return -3
	}
	if !m.selected(int(id - 1)) {
		return -1
	}
	d := &m.devices[id-1]
	if d.binding == 0 || d.binding != gen || qgen != 1 {
		return -4
	}
	if index >= uint64(queueCount(int(id-1))) {
		return -2
	}
	if d.state != 3 {
		return -8
	}
	if id == block+1 && m.deferred.generation != 0 {
		m.finishSector()
		if m.fault {
			return -8
		}
	}
	m.pump(int(id-1), int(index))
	return 0
}

func (m *vm) signal(d *device) {
	if m.kh.backend == 0 {
		return
	}
	if d.irqSeq == ^uint64(0) {
		d.state = 6
		d.status |= needsReset
		return
	}
	d.irqSeq++
	if d == &m.devices[tunnel] || d == &m.devices[files] || d == &m.devices[agent] {
		m.publish(130, true)
	} else {
		m.publish(2, true)
	}
}
