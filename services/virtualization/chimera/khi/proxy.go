package khi

import (
	"bytes"
	"slices"
	"sync"

	m "glenda/services/virtualization/chimera/manager"
)

// Export is supplied by the local resource provider after approval. Limit
// identifies the sole permitted tunnel slot or agent program.
type Export struct {
	Principal, Generation uint64
	Scope                 m.Scope
	Limit                 uint64
}
type remote struct {
	scope                         m.Scope
	active, closed, closing, done bool
}
type request struct {
	session   uint64
	op, count uint32
	closing   bool
}
type Proxy struct {
	mu        sync.Mutex
	channel   *Channel
	export    Export
	sessions  map[uint64]*remote
	requests  map[uint64]request
	lastGrant uint64
	retired   bool
}

// BindExport transfers exclusive use of a fresh typed channel. No raw
// methods can address this generation once the proxy is installed.
func (c *Channel) BindExport(e Export) (*Proxy, Status) {
	c.host.mu.Lock()
	defer c.host.mu.Unlock()
	if s := c.host.checkQueue(c.id, c.gen, 0, 1); s != OK {
		return nil, s
	}
	if c.tokens == nil || c.proxy || c.serial != 0 || e.Principal == 0 || e.Generation == 0 {
		return nil, Denied
	}
	switch e.Scope {
	case m.AccessTerminal, m.FileLookup:
		if e.Limit != 0 {
			return nil, Denied
		}
	case m.AccessTunnel, m.AgentExecute:
		if e.Limit == 0 {
			return nil, Denied
		}
	default:
		return nil, Unsupported
	}
	c.proxy = true
	return &Proxy{channel: c, export: e, sessions: map[uint64]*remote{1: {scope: e.Scope, active: true}}, requests: make(map[uint64]request)}, OK
}

func arguments(b []byte, n uint32) bool {
	if n > 128 || len(b) < 4 || len(b) > 32768 || le.Uint32(b) != n {
		return false
	}
	b = b[4:]
	for range n {
		if len(b) < 4 {
			return false
		}
		k := le.Uint32(b)
		b = b[4:]
		if uint64(k) > uint64(len(b)) || bytes.IndexByte(b[:k], 0) >= 0 {
			return false
		}
		b = b[k:]
	}
	return len(b) == 0
}

func closeOp(scope m.Scope) uint32 {
	switch scope {
	case m.AccessTerminal, m.AccessTunnel:
		return 3
	case m.AgentExecute, m.FileReadOnly:
		return 2
	case m.StreamDuplex:
		return 4
	}
	return 0
}

// check translates the original tightly packed IDL values; grant and
// output lengths are checked independently from the frame codec.
func check(e Export, scope m.Scope, c Call) (uint32, bool) {
	v, in, out := c.Values, c.Input, c.OutputCapacity
	empty := len(in) == 0 && out == 0
	if c.Method == 0 {
		return 0, false
	}
	if c.Method == closeOp(scope) {
		return 0, empty && !c.Grant && len(v) == 0
	}
	if c.Grant {
		if len(v) < 16 || le.Uint64(v) != e.Generation || le.Uint64(v[8:]) == 0 || out != 0 {
			return 0, false
		}
		switch scope {
		case m.FileLookup:
			return 0, c.Method == 1 && len(v) == 20 && uint64(le.Uint32(v[16:])) == uint64(len(in))
		case m.AccessTerminal:
			return 0, c.Method == 1 && len(v) == 16 && empty
		case m.AccessTunnel:
			return 0, c.Method == 2 && len(v) == 24 && empty && le.Uint64(v[16:]) == e.Limit
		}
		return 0, false
	}
	switch scope {
	case m.FileReadOnly:
		return out, c.Method == 1 && len(v) == 12 && len(in) == 0 && le.Uint32(v[8:]) == out
	case m.StreamDuplex:
		switch c.Method {
		case 1:
			return out, len(v) == 4 && len(in) == 0 && le.Uint32(v) == out
		case 2:
			return uint32(len(in)), len(v) == 4 && out == 0 && uint64(le.Uint32(v)) == uint64(len(in))
		case 3:
			return 0, len(v) == 0 && empty
		}
	case m.AgentExecute:
		return out, c.Method == 1 && len(v) == 20 && le.Uint64(v) == e.Limit && out >= 1 && out <= 65536 && le.Uint32(v[16:]) == out && uint64(le.Uint32(v[12:])) == uint64(len(in)) && arguments(in, le.Uint32(v[8:]))
	}
	return 0, false
}

func (p *Proxy) Submit(principal uint64, c Call) (uint64, Status) {
	p.mu.Lock()
	defer p.mu.Unlock()
	u := p.sessions[c.Session]
	if principal != p.export.Principal || u == nil || u.closed || !u.active {
		return 0, Denied
	}
	if len(c.Values) > 64 || len(c.Input) > 65536 {
		return 0, Invalid
	}
	c.Values = bytes.Clone(c.Values)
	c.Input = bytes.Clone(c.Input)
	count, ok := check(p.export, u.scope, c)
	if !ok {
		return 0, Denied
	}
	if c.Grant && le.Uint64(c.Values[8:]) <= p.lastGrant {
		return 0, Stale
	}
	closing := closeOp(u.scope) == c.Method
	id, s := p.channel.submit(c, true, false)
	if s == OK {
		if c.Grant {
			p.lastGrant = le.Uint64(c.Values[8:])
		}
		p.requests[id] = request{c.Session, c.Method, count, closing}
		if closing {
			p.fence(c.Session)
			u.closing = true
		}
	}
	return id, s
}

func valid(scope m.Scope, q request, r Reply) bool {
	if r.Business != 0 {
		return r.Business <= 10 && ((scope != m.FileLookup && scope != m.FileReadOnly) || r.Business <= 3)
	}
	if r.Token != 0 {
		return len(r.Values) == 16 && len(r.Output) == 0
	}
	if q.closing || q.op == 3 {
		return len(r.Values) == 0 && len(r.Output) == 0
	}
	if scope == m.AgentExecute {
		return len(r.Values) == 16 && le.Uint32(r.Values[8:]) == uint32(len(r.Output)) && le.Uint32(r.Values[12:])&^1 == 0
	}
	return len(r.Values) == 4 && le.Uint32(r.Values) <= q.count && (q.op == 2 || le.Uint32(r.Values) == uint32(len(r.Output)))
}

func (p *Proxy) Collect() (Reply, Status) {
	p.mu.Lock()
	defer p.mu.Unlock()
	r, s := p.channel.collect(true)
	if s != OK {
		return Reply{}, s
	}
	q := p.requests[r.Serial]
	u := p.sessions[q.session]
	if u == nil || !valid(u.scope, q, r) {
		c := p.channel
		c.host.mu.Lock()
		defer c.host.mu.Unlock()
		if c.host.checkQueue(c.id, c.gen, 1, 1) == OK {
			c.host.devices[c.id-1].state = isolated
		}
		return Reply{}, Fault
	}
	delete(p.requests, r.Serial)
	if q.closing {
		u.done = r.Business == 0
		return r, OK
	}
	if r.Token != 0 {
		scope := m.StreamDuplex
		if u.scope == m.FileLookup {
			scope = m.FileReadOnly
		}
		p.sessions[r.Token] = &remote{scope: scope, closed: u.closed}
	}
	if u.closed {
		return Reply{Serial: r.Serial}, Stale
	}
	return r, OK
}

// Delivered is called by the local installer only after grant delivery.
// A failed delivery closes admission immediately, retaining cleanup.
func (p *Proxy) Delivered(token uint64, success bool) Status {
	p.mu.Lock()
	defer p.mu.Unlock()
	u := p.sessions[token]
	if u == nil || u.closed || u.active {
		return Stale
	}
	if !success {
		p.fence(token)
		return OK
	}
	s := p.channel.confirmGrant(token, true)
	u.active = s == OK
	return s
}
func (p *Proxy) fence(token uint64) {
	for k, u := range p.sessions {
		if k == token || token == 1 {
			u.closed = true
		}
	}
	p.channel.revokeGrant(token, true)
}
func (p *Proxy) Revoke(token uint64) Status {
	p.mu.Lock()
	defer p.mu.Unlock()
	if u := p.sessions[token]; u == nil || u.closed {
		return Stale
	}
	p.fence(token)
	return OK
}

// Cleanup queues one close at a time. Calls already published, including
// closes of unknown outcome, are never resubmitted. Busy obligations stay
// with this proxy until a confirmed close or external generation drain.
func (p *Proxy) Cleanup() (uint64, Status) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.retired {
		return 0, Closed
	}
	busy := len(p.requests) > 0
	// No unconfirmed close can be retried, but it must not obstruct
	// independent children. Only the root needs every child to drain.
	for _, root := range []bool{false, true} {
		if root && busy {
			return 0, Busy
		}
		for k, u := range p.sessions {
			if (k == 1) != root || !u.closed || u.done {
				continue
			}
			op := closeOp(u.scope)
			if op == 0 {
				u.done = true
				continue
			}
			occupied := u.closing
			for _, q := range p.requests {
				if q.session == k {
					occupied = true
					break
				}
			}
			if occupied {
				busy = true
				continue
			}
			id, s := p.channel.submit(Call{Session: k, Method: op}, true, true)
			if s == OK {
				p.requests[id] = request{session: k, op: op, closing: true}
				u.closing = true
			}
			return id, s
		}
	}
	return 0, OK
}

// Retire relinquishes the old pins only after the device owner's successful
// drain. Return the exact unsettled serials once as UNKNOWN. A timeout,
// isolated backend, admission fence or a lost close receipt is insufficient.
func (p *Proxy) Retire() ([]uint64, Status) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.retired {
		return nil, Stale
	}
	c := p.channel
	h := c.host
	h.mu.Lock()
	d := h.devices[c.id-1]
	if d.gen == c.gen && d.state != removed {
		h.mu.Unlock()
		return nil, Busy
	}
	c.memory = nil
	c.calls = nil
	c.tokens = nil
	h.mu.Unlock()
	abandoned := make([]uint64, 0, len(p.requests))
	for seq := range p.requests {
		abandoned = append(abandoned, seq)
	}
	slices.Sort(abandoned)
	p.requests = nil
	p.sessions = nil
	p.retired = true
	if len(abandoned) > 0 {
		return abandoned, Unknown
	}
	return nil, OK
}
