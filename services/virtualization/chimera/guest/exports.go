package guest

// The reserved fourth MiB is subdivided into three non-overlapping
// 256 KiB pools. No queue may point into another export's pool.
const (
	tunnel        = 3
	files         = 4
	agent         = 5
	channelExtent = 256 << 10
	channelLimit  = 4096
)

// Private supervisor order, only before Accept. No guest request can
// choose the protocol, open a binding or install a new generation.
func (m *vm) installExports(p []uint64) bool {
	if m.kh.offered&(khTunnel|khTyped) != (khTunnel|khTyped) || m.kh.backend == 0 || m.kh.accepted || m.kh.sealed || m.gate == 0 || m.devices[tunnel].binding != 0 || p[1] != 0 || p[2] != 7 {
		return false
	}
	for i := 3; i < 6; i++ {
		if p[i] == 0 || p[i]>>56 != 0 {
			return false
		}
		for j := 3; j < i; j++ {
			if p[j] == p[i] {
				return false
			}
		}
	}
	for i := tunnel; i <= agent; i++ {
		m.devices[i] = device{binding: p[i], state: 1, irqSeq: 1}
	}
	return true
}

// Host queue numbers correspond to the guest's RX and TX directions.
// One KHR1 frame occupies exactly one chain. An unavailable peer leaves
// the descriptor owned by its publisher, with no used-ring advance.
func (m *vm) channelRequest(index, number int) (uint32, bool, bool) {
	c := &chain
	rx := number == 0
	if c.bytes == 0 || c.bytes > 65536 {
		return 0, false, false
	}
	for i := 0; i < c.count; i++ {
		if c.segments[i].write != rx {
			return 0, false, false
		}
	}
	key := m.devices[index].binding<<8 | uint64(index+1)
	if rx {
		if index != tunnel && c.bytes < 128+channelLimit {
			return 0, false, false
		}
		clear(staging[:c.bytes])
		n := m.io(11, c.bytes, key)
		if n == 0 {
			return 0, false, true
		}
		if n > c.bytes || index != tunnel && (n < 64 || n > 128+channelLimit) {
			return 0, false, false
		}
		if !m.transfer(0, staging[:n], true) {
			return 0, false, false
		}
		return uint32(n), true, true
	}
	if index != tunnel && (c.bytes < 64 || c.bytes > 128+channelLimit) {
		return 0, false, false
	}
	if !m.transfer(0, staging[:c.bytes], false) {
		return 0, false, false
	}
	n := m.io(12, c.bytes, key)
	if n == 0 {
		return 0, false, true
	}
	return 0, n == c.bytes, n == c.bytes
}
