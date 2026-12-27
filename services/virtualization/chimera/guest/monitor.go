package guest

const (
	console    = 0
	block      = 1
	network    = 2
	maxDepth   = 256
	versionOne = uint64(1) << 32
	needsReset = 64
	driverOK   = 4
)

type queue struct {
	binding, generation uint64
	size                uint32
	desc, avail, used   uint64
	cursor              uint16
	ready               bool
}

type device struct {
	state, binding, irqSeq                      uint64
	deviceSel, driverSel, selected, status, irq uint32
	features                                    uint64
	queues                                      [2]queue
}

type vm struct {
	deferred                  deferredBlock
	fast                      fastLinks
	stale                     bool
	copied                    uint64
	loans                     bool
	last                      uint64
	carrier                   hardwareCarrier
	kh                        hosting
	indirect, fault           bool
	ram, cpus, gate, capacity uint64
	readonly                  bool
	devices                   [6]device
}

var machine vm

// Dispatch expects sixteen private words from the serialized carrier.
// Operation 0 installs Linux. Operations 1/2 handle MMIO reads/writes,
// 3 polls level sources and 4 delivers authenticated HVCs. Operation 5
// installs a KHI payload. Operation 6 handles a registered hosted return.
// Operations 8/9 suspend and resume a single hardware runner.
// No guest-provided integer may be used as a host buffer address.
func Dispatch(p []uint64) {
	if len(p) < 16 {
		if len(p) > 0 {
			p[0] = 1
		}
		return
	}
	op := p[0]
	p[0] = 1
	if machine.carrier.active.thread != 0 && op != 9 {
		return
	}
	if op == 0 || op == 5 || op == 7 {
		if resident && (op == 5 || (op == 0 || p[6] == 1) && p[15] != 1) {
			return
		}
		if p[15] > 1 || p[15] == 1 && (p[9] == 0 || op != 0 && p[6] != 1) {
			return
		}
		if op == 0 && boot(p) || op == 5 && bootHosted(p) || op == 7 && bootPayload(p) {
			if p[15] == 1 {
				machine.indirect = true
				machine.loans = op == 0
				machine.ram = 0
			}
			p[0] = 0
		}
		return
	}
	if machine.fault || machine.ram == 0 && !machine.indirect || p[1] >= machine.cpus {
		return
	}
	switch op {
	case 12:
		if !machine.installExports(p) {
			return
		}
	case 11:
		if !machine.consumeBells(p[2], p[3]) {
			return
		}
	case 8, 9:
		if !machine.indirect || machine.kh.backend == 2 || !machine.carrier.transfer(op, p) {
			return
		}
	case 1, 2:
		if machine.kh.backend != 0 {
			return
		}
		// A rejected fast match cannot become a different valid bell
		// when converting the VMM exit payload to a register value.
		if op == 2 && p[2]&0xffff == 0x50 && p[4]>>32 != 0 {
			return
		}
		val, ok := machine.mmio(p[2], p[3], op == 2, uint32(p[4]))
		if !ok {
			return
		}
		p[4] = uint64(val)
	case 3:
		if machine.kh.backend != 0 {
			machine.tick(p[13])
		}
		machine.pump(console, 0)
		machine.pump(network, 0)
		p[2] = 0
		if machine.kh.backend != 0 {
			// A parked KHI owner rechecks the monitor snapshot before WFI.
			// The direct caller receives only the original HVC result.
			k := &machine.kh
			p[3], p[4], p[5], p[6], p[7] = k.event, 1, k.pending, k.deadline, 0
			if k.sealed {
				p[7] = 1
			}
			if machine.kh.pending != 0 {
				p[2] = 8
			}
			break
		}
		for i := range machine.devices {
			if machine.devices[i].irq != 0 {
				p[2] |= 1 << i
			}
		}
	case 4:
		if p[2] == khIdle && machine.kh.backend == 1 {
			machine.tick(p[13])
		}
		machine.hostingCall(p, 1)
	case 6:
		if machine.kh.backend == 2 {
			machine.tick(p[13])
		}
		machine.hostingCall(p, 2)
	default:
		return
	}
	if !machine.fault {
		if machine.fast.root != 0 && (op == 1 || op == 2 || op == 3 || op == 11) {
			p[12] = machine.readyBells()
		}
		p[0] = 0
	}
}

func (m *vm) advertised(index int) uint64 {
	if index >= tunnel {
		return 0
	}
	switch index {
	case block:
		features := versionOne | 1<<9
		if m.readonly {
			features |= 1 << 5
		}
		return features
	case network:
		return versionOne | 1<<5
	}
	return versionOne
}

func (m *vm) config(index int, offset, width uint64) (uint32, bool) {
	if width != 1 && width != 2 && width != 4 || offset%width != 0 {
		return 0, false
	}
	var value uint64
	switch index {
	case network:
		value = 0x0100004c4702
	case block:
		value = m.capacity / 512
	}
	if offset >= 8 {
		return 0, true
	}
	return uint32(value>>(offset*8)) & uint32((uint64(1)<<(8*width))-1), true
}

func (d *device) fail()         { d.status |= needsReset; d.irq |= 2 }
func (d *device) running() bool { return d.status&(driverOK|needsReset|128) == driverOK }
func queueCount(index int) uint32 {
	if index == block {
		return 1
	}
	return 2
}

func (m *vm) mmio(gpa, width uint64, write bool, v uint32) (uint32, bool) {
	if gpa < 0xa000000 || gpa >= 0xa021000 {
		return 0, false
	}
	index := int((gpa - 0xa000000) >> 16)
	off := gpa & 0xffff
	if off >= 4096 {
		return 0, false
	}
	if off >= 0x100 {
		if write {
			return 0, false
		}
		return m.config(index, off-0x100, width)
	}
	if width != 4 || off%4 != 0 {
		return 0, false
	}
	d := &m.devices[index]
	valid := d.selected < queueCount(index)
	q := &d.queues[d.selected&1]
	if !write {
		switch off {
		case 0:
			return 0x74726976, true
		case 4:
			return 2, true
		case 8:
			if index == block && m.capacity == 0 {
				return 0, true
			}
			return 3 - uint32(index), true
		case 12:
			return 0x474c4e44, true
		case 16:
			if d.deviceSel < 2 {
				return uint32(m.advertised(index) >> (32 * d.deviceSel)), true
			}
		case 0x34:
			if valid {
				return maxDepth, true
			}
		case 0x44:
			if valid && q.ready {
				return 1, true
			}
		case 0x60:
			return d.irq, true
		case 0x70:
			return d.status, true
		}
		return 0, true
	}
	switch off {
	case 0x14:
		d.deviceSel = v
	case 0x24:
		d.driverSel = v
	case 0x20:
		if d.status&8 != 0 || d.driverSel > 1 {
			d.fail()
			break
		}
		shift := 32 * d.driverSel
		d.features = d.features&^(uint64(0xffffffff)<<shift) | uint64(v)<<shift
	case 0x30:
		d.selected = v
	case 0x38, 0x44, 0x80, 0x84, 0x90, 0x94, 0xa0, 0xa4:
		if !valid || q.ready || d.status&8 == 0 {
			d.fail()
			break
		}
		switch off {
		case 0x38:
			q.size = v
		case 0x44:
			if v != 1 || !m.validQueue(index, q) || !m.pinQueue(q, index, int(d.selected)) {
				d.fail()
			} else {
				q.ready = true
			}
		default:
			ptr := &q.desc
			if off >= 0xa0 {
				ptr = &q.used
			} else if off >= 0x90 {
				ptr = &q.avail
			}
			shift := (off & 4) * 8
			*ptr = *ptr&^(uint64(0xffffffff)<<shift) | uint64(v)<<shift
		}
	case 0x50:
		if v >= queueCount(index) || !d.queues[v].ready {
			d.fail()
			break
		}
		m.pump(index, int(v))
	case 0x64:
		d.irq &^= v & 3
	case 0x70:
		if v == 0 {
			for i := range d.queues {
				old := &d.queues[i]
				if old.ready && !m.loan(old, 6, 0, 0, 0, 0) {
					d.fail()
					m.fault = true
					return 0, false
				}
			}
			*d = device{}
			break
		}
		if v&d.status != d.status || v&^uint32(207) != 0 || v&1 == 0 || v&8 != 0 && v&3 != 3 || v&4 != 0 && v&8 == 0 {
			d.fail()
			break
		}
		if v&8 != 0 && (d.features&versionOne == 0 || d.features&^m.advertised(index) != 0) {
			v &^= 12
		}
		d.status = v
		if d.running() {
			for i := uint32(0); i < queueCount(index); i++ {
				if !d.queues[i].ready {
					d.fail()
				}
			}
		}
	}
	return 0, true
}

func inRAM(addr, n uint64) bool {
	return n != 0 && addr >= ramBase && addr < ramBase+ramBytes && n <= ramBase+ramBytes-addr
}

func (q *queue) area(i int) (uint64, uint64) {
	n := uint64(q.size)
	switch i {
	case 0:
		return q.desc, 16 * n
	case 1:
		return q.avail, 6 + 2*n
	default:
		return q.used, 6 + 8*n
	}
}

func (m *vm) overlapsQueue(addr, n uint64) bool {
	for i := range m.devices {
		for j := range m.devices[i].queues {
			q := &m.devices[i].queues[j]
			if q.ready {
				for k := 0; k < 3; k++ {
					if base, size := q.area(k); intersects(addr, n, base, size) {
						return true
					}
				}
			}
		}
	}
	return false
}

func (m *vm) validQueue(index int, q *queue) bool {
	if q.size < 2 || q.size > maxDepth || q.size&(q.size-1) != 0 || q.desc%16 != 0 || q.avail%2 != 0 || q.used%4 != 0 {
		return false
	}
	for i := 0; i < 3; i++ {
		addr, n := q.area(i)
		if !m.allowed(index, addr, n) || m.overlapsQueue(addr, n) {
			return false
		}
		for j := 0; j < i; j++ {
			if base, size := q.area(j); intersects(addr, n, base, size) {
				return false
			}
		}
	}
	return true
}
