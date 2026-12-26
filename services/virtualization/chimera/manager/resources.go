package manager

// Resources is owned by the serialized supervisor mailbox. Its reservations
// precede device publication. Providers still own the actual device, reset
// and isolation groups. A snapshot here is never authority to assign one.
type Resource struct {
	Item, Epoch, Branch, Partition, Kind, Rights uint64
	Address, Isolation, Reset                    uint64
	Imported, Ready                              bool
}
type Rule struct {
	Branch, Partition, Kind, Rights, Ceiling, Limit uint64
}
type Key struct{ Instance, Generation uint64 }

type binding struct {
	owner                         Key
	source                        Resource
	token, rights, refs, blockers uint64
	live, closing                 bool
}
type Resources struct {
	view          [8]Resource
	leases        [16]binding
	last, version uint64
}

func (r *Resources) Version() uint64 { return r.version }
func (r *Resources) next() bool {
	if r.version == ^uint64(0) {
		return false
	}
	r.version++
	return true
}

// Update accepts only provider snapshots, including explicit revocation
// (Imported=false). An address may return only with a fresh identity.
func (r *Resources) Update(x Resource) uint64 {
	if x.Item == 0 || x.Item > uint64(len(r.view)) || x.Epoch == 0 || x.Branch == 0 || x.Partition == 0 || x.Kind < 1 || x.Kind > 6 {
		return Invalid
	}
	if (x.Kind == 4 || x.Kind == 5) && (x.Address == 0 || x.Isolation == 0 || x.Reset == 0) {
		return Denied
	}
	old := r.view[x.Item-1]
	if sameResource(old, x) {
		return 0
	}
	if x.Epoch < old.Epoch || x.Epoch == old.Epoch && (!old.Imported || x.Imported) {
		return Stale
	}
	if !r.next() {
		return NoResource
	}
	r.view[x.Item-1] = x
	for i := range r.leases {
		b := &r.leases[i]
		if b.token != 0 && b.source.Item == x.Item {
			b.closing = true
			b.live = false
		}
	}
	return 0
}

func overlaps(a, b Resource) bool {
	return a.Isolation != 0 && b.Isolation != 0 && (a.Item == b.Item || a.Address == b.Address || a.Isolation == b.Isolation || a.Reset == b.Reset)
}

// Reserve takes rules from the installed plan, never from client input.
// Duplicate matches can narrow a request but cannot union two grants.
func (r *Resources) Reserve(k Key, version, item, epoch, requested uint64, rule Rule) (uint64, uint64) {
	if k.Instance == 0 || k.Generation == 0 || item == 0 || item > uint64(len(r.view)) || requested == 0 {
		return 0, Invalid
	}
	x := r.view[item-1]
	if version != r.version || x.Epoch != epoch {
		return 0, Stale
	}
	allowed := x.Rights & rule.Rights & rule.Ceiling
	if !x.Imported || x.Branch != rule.Branch || x.Partition != rule.Partition || x.Kind != rule.Kind || requested & ^allowed != 0 {
		return 0, Denied
	}
	var count uint64
	free := -1
	for i := range r.leases {
		b := &r.leases[i]
		if b.token == 0 {
			if free < 0 {
				free = i
			}
			continue
		}
		if sameOwner(b.owner, k) && b.source.Item == item && b.source.Epoch == epoch {
			if b.closing {
				return 0, Closed
			}
			if requested & ^b.rights != 0 {
				return 0, Denied
			}
			return b.token, 0
		}
		if overlaps(x, b.source) {
			return 0, Conflict
		}
		if sameOwner(b.owner, k) && b.source.Kind == rule.Kind && b.source.Branch == rule.Branch {
			count++
		}
	}
	if count >= rule.Limit || free < 0 || r.last == ^uint64(0) {
		return 0, NoResource
	}
	r.last++
	r.leases[free] = binding{owner: k, source: x, token: r.last, rights: requested}
	return r.last, 0
}

func (r *Resources) find(k Key, token uint64) *binding {
	if token == 0 {
		return nil
	}
	for i := range r.leases {
		b := &r.leases[i]
		if sameOwner(b.owner, k) && b.token == token {
			return b
		}
	}
	return nil
}
func (r *Resources) Publish(k Key, token, version uint64) uint64 {
	b := r.find(k, token)
	if b == nil || r.version != version || !sameResource(b.source, r.view[b.source.Item-1]) {
		return Stale
	}
	if b.closing {
		return Closed
	}
	if !b.source.Ready {
		return Busy
	}
	b.live = true
	return 0
}

func (r *Resources) Open(k Key, token, rights uint64) uint64 {
	b := r.find(k, token)
	if b == nil {
		return Stale
	}
	if b.closing || !b.live {
		return Closed
	}
	if rights == 0 || rights & ^b.rights != 0 {
		return Denied
	}
	if b.refs == ^uint64(0) {
		return NoResource
	}
	b.refs++
	return 0
}
func (r *Resources) Release(k Key, token uint64) uint64 {
	b := r.find(k, token)
	if b == nil || b.refs == 0 {
		return Stale
	}
	b.refs--
	return 0
}

// Settle consumes an authoritative drain report for this exact binding.
// Blocker bit 3 includes unresolved DMA. Force never waives it.
func (r *Resources) Settle(k Key, token, blockers uint64, force bool) uint64 {
	b := r.find(k, token)
	if b == nil {
		return Stale
	}
	if blockers > 63 {
		return Invalid
	}
	if b.refs != 0 && !force && !b.closing {
		return Busy
	}
	b.live = false
	b.closing = true
	b.blockers = blockers
	if blockers != 0 || b.refs != 0 {
		return Busy
	}
	*b = binding{}
	return 0
}

// Use the entries returned by the partition service. If one reservation
// fails, no prefix can remain installed on the failed instance.
func (m *Manager) reserveDevices() uint64 {
	k := Key{m.instance, m.generation}
	if m.visible != 7 || m.revision == 0 {
		return Denied
	}
	for i := uint64(0); i < 3; i++ {
		item := i + 1
		x := m.devices.view[i]
		token, rc := m.devices.Reserve(k, m.devices.version, item, x.Epoch, 3, approvedRule(item))
		if rc != 0 {
			for j := uint64(0); j < i; j++ {
				if m.devices.Settle(k, m.tokens[j], 0, true) != 0 {
					return Busy
				}
				m.tokens[j] = 0
			}
			return rc
		}
		m.tokens[i] = token
	}
	m.view = m.devices.version
	return 0
}
func (m *Manager) publishDevices() uint64 {
	k := Key{m.instance, m.generation}
	for i := range m.tokens {
		if rc := m.devices.Publish(k, m.tokens[i], m.view); rc != 0 {
			return rc
		}
	}
	return 0
}
func (m *Manager) drainDevices(blockers uint64) uint64 {
	k := Key{m.instance, m.generation}
	for i := range m.tokens {
		if m.tokens[i] == 0 {
			continue
		}
		rc := m.devices.Settle(k, m.tokens[i], blockers, true)
		if rc != 0 && !(blockers != 0 && rc == Busy) {
			return rc
		}
		if rc == 0 {
			m.tokens[i] = 0
		}
	}
	return 0
}

func sameResource(a, b Resource) bool {
	return a.Item == b.Item && a.Epoch == b.Epoch && a.Branch == b.Branch &&
		a.Partition == b.Partition && a.Kind == b.Kind && a.Rights == b.Rights &&
		a.Address == b.Address && a.Isolation == b.Isolation && a.Reset == b.Reset &&
		a.Imported == b.Imported && a.Ready == b.Ready
}
func sameOwner(a, b Key) bool { return a.Instance == b.Instance && a.Generation == b.Generation }
