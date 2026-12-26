package guest

// The signed supervisor assigns a distinct root for each boot. A queue
// becomes eligible only after DRIVER_OK. After loss of readiness its old
// bit stays disabled until a supervisor installs a new root.
type fastLinks struct {
	root, seen, disabled uint64
}

func (m *vm) readyBells() uint64 {
	if m.fast.root == 0 {
		return 0
	}
	var mask uint64
	for i := 0; i < 4; i++ {
		dev, q := i, 0
		if i == 3 {
			dev, q = network, 1
		}
		d := &m.devices[dev]
		if d.running() && d.queues[q].ready {
			mask |= 1 << i
		}
	}
	m.fast.disabled |= m.fast.seen &^ mask
	m.fast.seen |= mask
	return mask &^ m.fast.disabled
}

func (m *vm) consumeBells(root, bits uint64) bool {
	if root == 0 || m.kh.backend != 0 {
		return false
	}
	if bits == 0 {
		if m.fast.root != 0 {
			return false
		}
		m.fast.root = root
		return true
	}
	if m.fast.root != root || bits&^m.readyBells() != 0 {
		return false
	}
	for i := 0; i < 4; i++ {
		if bits&(1<<i) != 0 {
			dev, q := i, 0
			if i == 3 {
				dev, q = network, 1
			}
			m.pump(dev, q)
			if m.fault {
				return false
			}
		}
	}
	return true
}
