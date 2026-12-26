package manager

// The VM product has three fixed virtual branches. The resource provider
// serializes writers to the virtual disk across proposals. No physical bus
// addresses, passthrough devices, or reset controllers are granted here.
func approvedRule(item uint64) Rule {
	return Rule{Branch: item, Partition: 1, Kind: item, Rights: 3, Ceiling: 3, Limit: 1}
}

// applyView accepts an ordered, complete snapshot from partition.View.
// Missing entries withdraw prior imports immediately. A duplicate version
// cannot alter the inventory, and a returning slot needs a new generation.
func (m *Manager) applyView(w *[32]uint64) uint64 {
	revision, mask := w[5], w[6]
	if w[3]|w[4] != 0 || revision == 0 || mask & ^uint64(7) != 0 {
		return Invalid
	}
	if revision < m.revision {
		return Stale
	}
	if revision == m.revision && mask != m.visible {
		return Conflict
	}
	// Validate the whole transition before invalidating any old binding.
	var changes uint64
	for i := uint64(0); i < 3; i++ {
		epoch := w[7+i]
		old := m.devices.view[i]
		present := mask&(1<<i) != 0
		if present != (epoch != 0) {
			return Invalid
		}
		if revision == m.revision && present && epoch != old.Epoch {
			return Conflict
		}
		if present && (epoch < old.Epoch || (epoch == old.Epoch && !old.Imported)) {
			return Stale
		}
		if present != old.Imported || present && epoch != old.Epoch {
			changes++
		}
	}
	if changes > ^uint64(0)-m.devices.version {
		return NoResource
	}
	for i := uint64(0); i < 3; i++ {
		item := i + 1
		x := m.devices.view[i]
		if mask&(1<<i) == 0 {
			if !x.Imported {
				continue
			}
			x.Imported = false
			x.Ready = false
		} else {
			x = Resource{Item: item, Epoch: w[7+i], Branch: item, Partition: 1, Kind: item, Rights: 3, Imported: true, Ready: true}
			if item == 1 {
				x.Isolation = 1
				x.Reset = 1
			}
		}
		if rc := m.devices.Update(x); rc != 0 {
			return rc
		}
	}
	m.revision, m.visible = revision, mask
	return 0
}

// Commands on the private supervisor transport always carry the sealed
// supervisor subject. The public protocol never accepts such a command.
// [3,4] instance and generation, [5] external revision, [6] item or token,
// [7] requested rights or blockers, [8] item generation or force bit.
func (m *Manager) deviceCommand(w *[32]uint64) uint64 {
	if w[2] != report {
		return Denied
	}
	for i := 10; i < 28; i++ {
		if w[i] != 0 {
			return Invalid
		}
	}
	if w[0] == Snapshot {
		return m.applyView(w)
	}
	if w[9] != 0 {
		return Invalid
	}
	k := Key{w[3], w[4]}
	if k.Instance == 0 || k.Generation == 0 || w[6] == 0 {
		return Invalid
	}
	if w[0] <= Open {
		if w[5] != m.revision || m.revision == 0 {
			return Stale
		}
	} else if w[5] != 0 {
		return Invalid
	}
	switch w[0] {
	case Reserve:
		if w[6] > 3 {
			return Denied
		}
		token, rc := m.devices.Reserve(k, m.devices.version, w[6], w[8], w[7], approvedRule(w[6]))
		w[28] = token
		return rc
	case Publish:
		if w[7]|w[8] != 0 {
			return Invalid
		}
		return m.devices.Publish(k, w[6], m.devices.version)
	case Open:
		if w[8] != 0 {
			return Invalid
		}
		return m.devices.Open(k, w[6], w[7])
	case Release:
		if w[7]|w[8] != 0 {
			return Invalid
		}
		return m.devices.Release(k, w[6])
	case Settle:
		if w[8] > 1 {
			return Invalid
		}
		return m.devices.Settle(k, w[6], w[7], w[8] != 0)
	}
	return Unsupported
}
