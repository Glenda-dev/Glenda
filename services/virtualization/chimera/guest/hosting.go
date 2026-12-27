package guest

// The isolated VM1 bring-up profile reserves one CPU and seven KHB1
// regions. It deliberately excludes physical devices and hotplug. The
// carrier maps RX and R ranges before handing control to the payload.
const (
	khBase     = 0x5fc00000
	khDepth    = 64
	khTotal    = 416
	khFeatures = 15
	khCatalog  = 16
	khTunnel   = 64
	khTyped    = 128
	khInstance = 7
	khGen      = 3
	khYield    = 0xc6004700
	khIdle     = 0xc6004701
	khLeave    = 0xc6004702
	khNotify   = 0xc6004703
)

type hosting struct {
	offered, selected               uint64
	resets                          resetLedger
	catalog                         uint64
	backend                         uint64
	accepted, sealed                bool
	seq, seen, ordinary             uint64
	stamp, event, pending, ipi      uint64
	now, deadline, period, timerGen uint64
}

func store64(p []byte, v uint64) { store32(p, uint32(v)); store32(p[4:], uint32(v>>32)) }
func words(p []byte, a, b, c, d uint64) {
	store64(p, a)
	store64(p[8:], b)
	store64(p[16:], c)
	store64(p[24:], d)
}

func bootHosted(p []uint64) bool {
	ram, n, source, file, rx, backend := p[1], p[2], p[3], p[4], p[5], p[6]
	if n != ramBytes || ram%4096 != 0 || !validRange(ram, n) || !validRange(source, file) || intersects(ram, n, source, file) ||
		rx == 0 || rx%4096 != 0 || rx > file || file > dataBase-ramBase || rx >= khBase-ramBase || backend < 1 || backend > 2 ||
		p[7] != 1 || p[8] == 0 || p[10]%512 != 0 || p[11] > 1 {
		return false
	}
	if p[14]&^3 != 0 || p[14] != 0 && p[9] == 0 || p[14]&1 != 0 && p[10] < 512 {
		return false
	}
	offered := uint64(khFeatures | khCatalog)
	if p[14]&2 != 0 {
		offered |= khTunnel | khTyped
	}
	machine = vm{ram: ram, cpus: 1, gate: p[9], capacity: p[10], readonly: p[11] != 0}
	if p[14]&1 != 0 {
		machine.deferred.hz = p[8]
	}
	machine.kh = hosting{offered: offered, catalog: 1, backend: backend, event: 1, deadline: ^uint64(0)}
	if machine.gate != 0 {
		for i := 0; i < tunnel; i++ {
			if i != block || machine.capacity != 0 {
				machine.devices[i] = device{binding: 1, state: 1, irqSeq: 1}
			}
		}
	}
	copy(machine.mem(ramBase, file), data(source, file))
	pages := machine.mem(khBase, 6*4096)
	clear(pages)
	words(pages, 0x13142484b, khTotal|1<<32|7<<48, offered, khFeatures)
	words(pages[32:], khInstance, khGen, 183|12<<16|khDepth<<32, khBase)
	words(pages[64:], p[8], 160|192<<32, khBase+4096, khBase+8192)
	words(pages[96:], khBase+12288, khBase+16384, 4096, khBase+20480)
	words(pages[128:], 64, 0, 0, 1)
	words(pages[160:], 0, 0, 64, 1)
	words(pages[192:], ramBase, rx, 6|5<<32, 1)
	words(pages[224:], ramBase+rx, khBase-ramBase-rx, 1|3<<32, 1)
	words(pages[256:], khBase, 4096, 2|1<<32, 1)
	words(pages[288:], khBase+4096, 8192, 3|3<<32, 1)
	words(pages[320:], khBase+12288, 4096, 4|1<<32, 1)
	words(pages[352:], khBase+16384, 4096, 3|3<<32, 1)
	words(pages[384:], khBase+20480, 4096, 4|1<<32, 1)
	machine.publish(0, false)
	p[1], p[2], p[3] = ramBase, khBase, khTotal
	return true
}

func (m *vm) publish(mask uint64, wake bool) {
	k := &m.kh
	if k.stamp >= ^uint64(0)-2 || wake && k.event == ^uint64(0) {
		k.sealed = true
		return
	}
	if wake {
		k.event++
	}
	k.pending |= mask
	k.stamp += 2
	event := scratch.event[:]
	e := event[:]
	store64(e, k.stamp-1)
	store64(e[8:], k.event)
	store64(e[16:], k.pending)
	store64(e[24:], k.deadline)
	words(e[32:], k.catalog, 1, 1, 0)
	if !m.access(khBase+20480, e, true) {
		k.sealed = true
		return
	}
	store64(e, k.stamp)
	if !m.access(khBase+20480, e[:8], true) {
		k.sealed = true
	}
}

func (m *vm) tick(now uint64) {
	k := &m.kh
	if k.sealed || now < k.now {
		return
	}
	k.now = now
	if m.deferred.generation != 0 && m.deferred.deadline <= now {
		m.finishSector()
	}
	if k.deadline > now || k.deadline == ^uint64(0) {
		return
	}
	next := ^uint64(0)
	if k.period != 0 {
		delta := k.period - (now-k.deadline)%k.period
		if delta < ^uint64(0)-now {
			next = now + delta
		}
	}
	k.deadline = next
	m.publish(4, true)
}

func (m *vm) hostingCall(p []uint64, backend uint64) {
	k := &m.kh
	fn, a, b, c, d := p[2], p[3], p[4], p[5], p[6]
	p[2], p[9], p[10], p[11], p[12] = 0, 0, 0, 0, 0
	if k.backend != backend {
		p[2] = ^uint64(0)
		return
	}
	if k.sealed {
		p[2] = ^uint64(7)
		return
	}
	switch fn {
	case khYield:
		if a|b|c|d != 0 {
			p[2] = ^uint64(1)
			return
		}
		m.finishSector()
		p[10] = 1
	case khIdle:
		if c|d != 0 || b != ^uint64(0) && b > k.now && b-k.now > 1<<63-1 {
			p[2] = ^uint64(1)
			return
		}
		// A stale nonzero observation takes the same supervisor path as
		// an event arriving just before registration. Its recheck must
		// consume the local signal without ever parking this CPU.
		if a != 0 && (k.event != a || k.pending == 0) && b > k.now {
			p[10] = 2
			p[11] = min(b, k.deadline)
			if m.deferred.generation != 0 {
				p[11] = min(p[11], m.deferred.deadline)
			}
		}
	case khLeave:
		if c|d != 0 || a < 1 || a > 4 {
			p[2] = ^uint64(1)
			return
		}
		// The single-CPU boot policy retires this context for every valid
		// Leave. Only the supervisor may decide the terminal status or
		// start a new instance. Retain no callable device/RAM pointers.
		m.finishSector()
		p[7], p[8] = k.seq, uint64(m.deferred.published)<<32|uint64(m.deferred.dropped)
		p[14], p[15] = k.selected, uint64(m.load16(khBase+8192+2))|uint64(m.load16(khBase+12288+2))<<16
		p[10], p[11], p[12] = 3, a, b
		k.sealed = true
		m.ram, m.gate, m.indirect = 0, 0, false
	case khNotify:
		if a != 0 {
			p[2] = uint64(m.notifyDevice(a, b, c, d))
			return
		}
		if c != 0 {
			p[2] = ^uint64(1)
			return
		}
		if b != khGen || d != khGen {
			p[2] = ^uint64(3)
			return
		}
		accepted := k.accepted
		if !m.drainControl() {
			k.sealed = true
			p[2] = ^uint64(7)
		} else if !accepted && k.accepted {
			// This slot is private to the monitor and is reset on every
			// direct exit. Never trust the incoming guest register.
			p[9] = 1
		}
	default:
		p[2] = ^uint64(0)
	}
}

// No callback can race the producer while the sole carrier is out. Snapshot
// each pair and command exactly once, retaining only the validated slot.
func (m *vm) drainControl() bool {
	k := &m.kh
	avail := scratch.avail[:]
	if !m.access(khBase+8192, avail[:], false) {
		return false
	}
	n := le16(avail[2:]) - uint16(k.seq)
	if n > khDepth/2 || le16(avail[:]) != 0 {
		return false
	}
	var heads uint64
	// A pair of independent catalog reads may complete out of order. Keep
	// sequence validation in submission order, and never defer a mutation.
	pair := n == 2
	var held uint64
	for ; n > 0; n-- {
		slot := k.seq % khDepth
		head := uint64(le16(avail[4+2*slot:]))
		if head >= khDepth || head%2 != 0 || heads&(1<<head) != 0 {
			return false
		}
		heads |= 1 << head
		desc := scratch.control[:]
		if !m.access(khBase+4096+head*16, desc[:], false) {
			return false
		}
		base := khBase + 16384 + head*64
		if le64(desc[:]) != base || le64(desc[8:]) != 64|1<<32|(head+1)<<48 || le64(desc[16:]) != base+64 || le64(desc[24:]) != 64|2<<32 {
			return false
		}
		req := scratch.command[:]
		if !m.access(base, req[:], false) {
			return false
		}
		if k.seq == ^uint64(0) || le64(req[8:]) != k.seq+1 {
			return false
		}
		op := le32(req[:])
		if pair && op != 2 {
			if n == 1 && !m.finishLookup(k.seq, held) {
				return false
			}
			pair = false
		}
		reply := scratch.reply[:]
		clear(reply)
		status := m.control([64]byte(req), reply[16:])
		k.seq++
		store64(reply[:], k.seq)
		store64(reply[8:], uint64(status))
		if !m.access(base+64, reply[:], true) {
			return false
		}
		if pair {
			if n == 2 {
				held = head
			} else if !m.finishLookup(k.seq-1, head) || !m.finishLookup(k.seq, held) {
				return false
			}
			continue
		}
		if !m.complete(khBase+12288, slot, uint16(k.seq), head|64<<32) {
			return false
		}
		mask := uint64(0)
		if op != 8 && op != 12 && op != 14 {
			k.ordinary = k.seq
			mask = 1
		}
		m.publish(mask, true)
		if k.sealed {
			return false
		}
	}
	return m.settleResets(false)
}

func (m *vm) finishLookup(index, head uint64) bool {
	if !m.complete(khBase+12288, (index-1)%khDepth, uint16(index), head|64<<32) {
		return false
	}
	m.kh.ordinary = index
	m.publish(1, true)
	return !m.kh.sealed
}

func (m *vm) control(req [64]byte, out []byte) int64 {
	k := &m.kh
	op, target, gen := le32(req[:]), le64(req[16:]), le64(req[24:])
	a, b, c, d := le64(req[32:]), le64(req[40:]), le64(req[48:]), le64(req[56:])
	if le32(req[4:]) != 0 {
		return -2
	}
	if op == 0 || op > 18 {
		return -1
	}
	if !k.accepted && op != 1 {
		return -3
	}
	switch op {
	case 1, 2:
		if target != khInstance {
			return -3
		}
		if gen != khGen {
			return -4
		}
		if c|d != 0 {
			return -2
		}
		if op == 1 {
			if k.seq != 0 || k.accepted {
				return -3
			}
			if b != 0 {
				return -2
			}
			if a&^k.offered != 0 || a&khFeatures != khFeatures {
				return -1
			}
			k.selected = a
			k.accepted = true
			store64(out, a)
			return 0
		}
		if a != k.catalog {
			return -4
		}
		return m.deviceNext(b, out)
	case 8, 9, 10:
		if target != 0 || d != 0 {
			return -2
		}
		if gen != 1 {
			return -4
		}
		if op == 8 {
			if b > 255 || b&1 == 0 && c != 0 || b&1 != 0 && (c < k.seen || c > k.seq) {
				return -2
			}
			if a == k.event {
				if b&1 != 0 {
					k.seen = c
				}
				if b&8 != 0 {
					k.ipi = 0
				}
				k.pending &^= b
				if k.ordinary > k.seen {
					k.pending |= 1
				}
				for i := range m.devices {
					if m.devices[i].irq != 0 {
						k.pending |= 2
						if i >= tunnel {
							k.pending |= 128
						}
					}
				}
			}
			store64(out, k.event)
			store64(out[8:], k.pending)
			return 0
		}
		if c != 0 {
			return -2
		}
		if op == 9 {
			if b > 1<<63-1 || a != ^uint64(0) && a > k.now && a-k.now > 1<<63-1 {
				return -2
			}
			if k.timerGen == ^uint64(0) {
				return -6
			}
			k.timerGen++
			k.deadline, k.period = a, b
			if a == 0 {
				k.deadline = ^uint64(0)
			}
			store64(out, k.timerGen)
			return 0
		}
		if b != 0 {
			return -2
		}
		if a != 0 {
			k.ipi |= a
			m.publish(8, true)
		}
		store64(out, k.ipi)
		store64(out[8:], k.event)
		return 0
	case 11, 15, 16, 17, 18:
		return -1
	case 12, 13, 14:
		if b|c|d != 0 {
			return -2
		}
		return k.resets.command(op, target, gen, a, out)
	}
	return m.deviceCommand(op, le64(req[8:]), target, gen, a, b, c, d, out)
}
