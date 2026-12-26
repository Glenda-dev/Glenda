package cluster

const (
	AttemptNS  uint64 = 1_000_000_000
	LifetimeNS        = 3 * AttemptNS
)

type attempt struct {
	nonce                ID
	sent, index, version uint64
}

// Lease is strictly local. Use monotonic nanoseconds and a different fresh
// nonce on every Start. Confirm/Install accept only authenticated replies
// from a currently provisioned voter. Suspend and time-source loss require
// Invalidate even when the apparent clock remains monotonic.
type Lease struct {
	cluster                          ID
	node, boot, config               uint64
	now, last, until, index, version uint64
	started                          bool
	view                             View
	attempts                         [3]attempt
	fetching                         *attempt
}

func NewLease(cluster ID, node, boot, config uint64) *Lease {
	return &Lease{cluster: cluster, node: node, boot: boot, config: config}
}

func (l *Lease) Invalidate() {
	l.until = 0
	l.fetching = nil
	l.attempts = [3]attempt{}
	l.started = false
}

func (l *Lease) advance(now uint64) bool {
	backward := now < l.now
	l.now = now
	if backward {
		l.Invalidate()
		return false
	}
	for i := range l.attempts {
		a := &l.attempts[i]
		if now-a.sent >= LifetimeNS {
			if l.fetching == a {
				l.fetching = nil
			}
			*a = attempt{}
		}
	}
	return true
}

func (l *Lease) Valid(now uint64) bool                      { return l.advance(now) && now < l.until }
func (l *Lease) Start(now uint64, nonce ID) ([]byte, error) { return l.start(now, nonce, false) }

// StartNow schedules an explicit barrier without revoking the previous
// confirmation. All attempts still expire three seconds after sending.
func (l *Lease) StartNow(now uint64, nonce ID) ([]byte, error) { return l.start(now, nonce, true) }
func (l *Lease) start(now uint64, nonce ID, immediate bool) ([]byte, error) {
	if !l.advance(now) || now > ^uint64(0)-LifetimeNS || nonce == (ID{}) || l.cluster == (ID{}) || l.node == 0 || l.boot == 0 || l.config == 0 {
		return nil, ErrInvalid
	}
	if !immediate && l.started && now-l.last < AttemptNS {
		return nil, ErrAgain
	}
	var free *attempt
	for i := range l.attempts {
		a := &l.attempts[i]
		if a.nonce == nonce {
			return nil, ErrDenied
		}
		if a.nonce == (ID{}) {
			free = a
		}
	}
	if free == nil {
		return nil, ErrAgain
	}
	*free = attempt{nonce: nonce, sent: now}
	l.last, l.started = now, true
	return le.AppendUint64(nonce[:], l.version), nil
}

func (l *Lease) Confirm(now uint64, b []byte) error {
	if !l.advance(now) || len(b) != 40 {
		return ErrInvalid
	}
	nonce := ID(b[:16])
	if nonce == (ID{}) {
		return ErrInvalid
	}
	for i := range l.attempts {
		a := &l.attempts[i]
		if a.nonce != nonce || a.index != 0 {
			continue
		}
		index, version, config := le.Uint64(b[16:]), le.Uint64(b[24:]), le.Uint64(b[32:])
		if config != l.config {
			l.Invalidate()
			return ErrDenied
		}
		if version < l.boot || version < l.version || index < version || index < l.index {
			*a = attempt{}
			return ErrDenied
		}
		a.index, a.version = index, version
		l.index, l.version = index, version
		if l.view.Version != version {
			l.until = 0
			l.fetching = a
			return ErrNeedView
		}
		return l.grant(a)
	}
	return ErrDenied
}

func (l *Lease) ViewRequest() []byte {
	if l.fetching == nil {
		return nil
	}
	return le.AppendUint64(nil, l.fetching.version)
}

func (l *Lease) Install(now uint64, b []byte) error {
	if !l.advance(now) || l.fetching == nil {
		return ErrDenied
	}
	a := l.fetching
	l.fetching = nil
	v, err := ParseView(b)
	if err != nil || v.Cluster != l.cluster || v.Config != l.config || v.Version != a.version || v.Applied < a.index || v.Applied < l.view.Applied || a.index != l.index {
		l.Invalidate()
		return ErrDenied
	}
	l.view = v
	return l.grant(a)
}

func (l *Lease) grant(a *attempt) error {
	r, ok := l.view.Lookup(l.node)
	if !ok || r.State != Allowed || r.Boot != l.boot {
		l.Invalidate()
		return ErrDenied
	}
	l.until = max(l.until, a.sent+LifetimeNS)
	*a = attempt{}
	return nil
}

// Observe incorporates local evidence but can never award more time.
func (l *Lease) Observe(v View) error {
	if !v.valid() || v.Cluster != l.cluster || v.Version < l.version || v.Applied < l.view.Applied {
		return ErrDenied
	}
	r, ok := v.Lookup(l.node)
	if v.Config != l.config || !ok || r.Boot != l.boot || r.State != Allowed {
		l.Invalidate()
		return ErrDenied
	}
	l.view = v
	l.view.Members = append([]Record(nil), v.Members...)
	l.version = v.Version
	return nil
}

// BindLease supplies the live local clock and confirmation for admin changes.
// Recovery voting and cold-boot registration run before business admission.
func (n *Node) BindLease(l *Lease, nowNS func() uint64) { n.lease, n.nowNS = l, nowNS }

func (n *Node) admitted() bool {
	return n.lease != nil && n.nowNS != nil && n.lease.node == n.self && n.lease.Observe(n.view) == nil && n.lease.Valid(n.nowNS())
}
