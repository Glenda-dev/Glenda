package manager

// Protocol identities are the fixed entries in the approved 1.0.0
// snapshots. Callers never supply a method bitmap or a grant target.
type Protocol uint64

const (
	ProtocolManager Protocol = 1 + iota
	ProtocolGuest
	ProtocolAccess
	ProtocolStream
	ProtocolFileSystem
	ProtocolFile
	ProtocolAgent
)

type Scope uint64

const (
	ManagerAudit Scope = 1 + iota
	ManagerLaunch
	ManagerManage
	GuestObserver
	GuestOperator
	AccessTerminal
	AccessTunnel
	StreamReader
	StreamDuplex
	FileLookup
	FileReadOnly
	AgentExecute
)

func (scope Scope) rights() (Protocol, uint64) {
	// Bit zero corresponds to service operation 1.
	switch scope {
	case ManagerAudit:
		return ProtocolManager, 0x15
	case ManagerLaunch:
		return ProtocolManager, 0x17
	case ManagerManage:
		return ProtocolManager, 0x1f
	case GuestObserver:
		return ProtocolGuest, 0x61
	case GuestOperator:
		return ProtocolGuest, 0x7f
	case AccessTerminal:
		return ProtocolAccess, 0x5
	case AccessTunnel:
		return ProtocolAccess, 0x6
	case StreamReader:
		return ProtocolStream, 0x9
	case StreamDuplex:
		return ProtocolStream, 0xf
	case FileLookup:
		return ProtocolFileSystem, 1
	case FileReadOnly:
		return ProtocolFile, 3
	case AgentExecute:
		return ProtocolAgent, 3
	}
	return 0, 0
}

// A branch is a trusted resource fact from the supervisor, never from the
// remote request. The class of each virtual port is immutable for its life.
type Branch struct {
	ID, Epoch uint64
	Scope     Scope
}
type client struct {
	branch                Branch
	owner, parent, remote uint64
	active, closed        bool
}
type Authority struct {
	key   Key
	last  uint64
	slots [32]client
}

func (a *Authority) activate(key Key) uint64 {
	if key.Instance == 0 || key.Generation == 0 || a.key.Instance != 0 {
		return Invalid
	}
	a.key = key
	return 0
}

// install is private to approved resource delivery. At most one initial
// session can own a channel generation. No handle is reused within a boot.
func (a *Authority) install(k Key, principal uint64, b Branch) (uint64, uint64) {
	if a.key.Instance == 0 || !sameOwner(a.key, k) {
		return 0, Stale
	}
	if principal == 0 || b.ID == 0 || b.Epoch == 0 {
		return 0, Denied
	}
	p, _ := b.Scope.rights()
	if p == 0 || p == ProtocolFile || p == ProtocolStream {
		return 0, Denied
	}
	for i := uint64(0); i < a.last; i++ {
		prev := &a.slots[i]
		if prev.branch.ID == b.ID {
			if prev.branch.Epoch >= b.Epoch {
				return 0, Stale
			}
			if !prev.closed {
				return 0, Busy
			}
		}
	}
	return a.add(client{branch: b, owner: principal, remote: 1, active: true})
}
func (a *Authority) add(c client) (uint64, uint64) {
	if a.last == uint64(len(a.slots)) {
		return 0, NoResource
	}
	a.slots[a.last] = c
	a.last++
	return a.last, 0
}

func (a *Authority) resolve(k Key, principal, h uint64, active bool) (*client, uint64) {
	if !sameOwner(a.key, k) || h == 0 || h > a.last {
		return nil, Stale
	}
	c := &a.slots[h-1]
	if principal == 0 || principal != c.owner {
		return nil, Denied
	}
	if c.closed {
		return nil, Closed
	}
	if active && !c.active {
		return nil, Denied
	}
	return c, 0
}

// Check validates the precise protocol as well as the operation. Sessions
// can overlap numerically on different protocol channels.
func (a *Authority) Check(k Key, principal, h uint64, protocol Protocol, method uint64) uint64 {
	c, rc := a.resolve(k, principal, h, true)
	if rc != 0 {
		return rc
	}
	p, rights := c.branch.Scope.rights()
	if protocol != p || method == 0 || method > 64 || rights&(1<<(method-1)) == 0 {
		return Denied
	}
	return 0
}
func childScope(p Protocol, method uint64) Scope {
	if p == ProtocolManager {
		if method == 3 {
			return GuestObserver
		}
		if method == 2 || method == 4 {
			return GuestOperator
		}
	}
	if p == ProtocolAccess && (method == 1 || method == 2) {
		return StreamDuplex
	}
	if p == ProtocolFileSystem && method == 1 {
		return FileReadOnly
	}
	return 0
}

// prepare stages an untrusted guest token. Data operations remain denied
// until the local resource grant has actually been delivered.
func (a *Authority) prepare(k Key, principal, h uint64, p Protocol, method, token uint64) (uint64, uint64) {
	if rc := a.Check(k, principal, h, p, method); rc != 0 {
		return 0, rc
	}
	scope := childScope(p, method)
	if scope == 0 || token <= 1 {
		return 0, Denied
	}
	c := &a.slots[h-1]
	for i := uint64(0); i < a.last; i++ {
		u := &a.slots[i]
		if u.branch.ID == c.branch.ID && u.branch.Epoch == c.branch.Epoch && u.remote == token {
			return 0, Stale
		}
	}
	b := c.branch
	b.Scope = scope
	return a.add(client{branch: b, owner: principal, parent: h, remote: token})
}
func (a *Authority) confirm(k Key, principal, h uint64) uint64 {
	c, rc := a.resolve(k, principal, h, false)
	if rc != 0 {
		return rc
	}
	if c.active || c.parent == 0 {
		return Stale
	}
	if _, rc := a.resolve(k, principal, c.parent, true); rc != 0 {
		return rc
	}
	c.active = true
	return 0
}

// Explicit revocation fences descendants, including prepared grants. Parent
// handles strictly precede child handles, so one forward pass suffices.
func (a *Authority) revoke(k Key, principal, h uint64) uint64 {
	c, rc := a.resolve(k, principal, h, false)
	if rc != 0 {
		return rc
	}
	c.closed = true
	for i := h; i < a.last; i++ {
		u := &a.slots[i]
		if u.parent != 0 && a.slots[u.parent-1].closed {
			u.closed = true
		}
	}
	return 0
}
func (a *Authority) seal() {
	for i := uint64(0); i < a.last; i++ {
		a.slots[i].closed = true
	}
}

// accessCommand is private to the supervisor. Issue requires an approved
// branch. All other operations check the immutable principal and handle.
func (m *Manager) accessCommand(w *[32]uint64) uint64 {
	if w[2] != report || m.state >= Stopping {
		return Denied
	}
	// A verified installed plan may expose only Manager.launch before
	// preparation. Child and device grants still require Prepared.
	if m.state < Prepared {
		if m.mode == 0 || m.instance == 0 || m.access.key.Instance == 0 {
			return Denied
		}
		switch w[0] {
		case Issue:
			if Scope(w[7]) != ManagerLaunch {
				return Denied
			}
		case Authorize:
			if Protocol(w[7]) != ProtocolManager || (w[8] != 1 && w[8] != 2 && w[8] != 5) {
				return Denied
			}
		case RevokeGrant:
		default:
			return Denied
		}
	}
	for i := 10; i < 28; i++ {
		if w[i] != 0 {
			return Invalid
		}
	}
	k := Key{w[3], w[4]}
	principal, h := w[5], w[6]
	var rc uint64
	switch w[0] {
	case Issue:
		if h != 0 {
			return Invalid
		}
		w[28], rc = m.access.install(k, principal, Branch{w[8], w[9], Scope(w[7])})
	case Authorize:
		if w[9] != 0 {
			return Invalid
		}
		return m.access.Check(k, principal, h, Protocol(w[7]), w[8])
	case StageGrant:
		w[28], rc = m.access.prepare(k, principal, h, Protocol(w[7]), w[8], w[9])
	case ConfirmGrant, RevokeGrant:
		if w[7]|w[8]|w[9] != 0 {
			return Invalid
		}
		if w[0] == ConfirmGrant {
			return m.access.confirm(k, principal, h)
		}
		return m.access.revoke(k, principal, h)
	default:
		return Unsupported
	}
	return rc
}
