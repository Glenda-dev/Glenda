package khi

// Call is prepared by the host's approved IDL proxy. Only the proxy may
// resolve the session, authorize the method and determine its input layout.
type Call struct {
	Session        uint64
	Method         uint32
	Grant          bool
	Values, Input  []byte
	OutputCapacity uint32
}

type grantToken struct {
	parent         uint64
	active, closed bool
}

// Called under the host lock. Parent links point to strictly older tokens.
func (c *Channel) activeToken(t uint64) bool {
	for t != 0 {
		u, ok := c.tokens[t]
		if !ok || u.closed || !u.active {
			return false
		}
		t = u.parent
	}
	return true
}

type pendingCall struct {
	session                 uint64
	method, flags, capacity uint32
	operation               [16]byte
}

// Reply is private transport data. The proxy must validate the business
// code and IDL shape, then install and confirm any grant before use.
type Reply struct {
	Serial, Token  uint64
	Business       int32
	Values, Output []byte
}

// Submit admits one authorized call. A positive serial is never replayed.
// Backpressure leaves the caller's data and all serials unconsumed.
func (c *Channel) Submit(call Call) (uint64, Status) {
	return c.submit(call, false, false)
}
func (c *Channel) submit(call Call, proxy bool, cleanup bool) (uint64, Status) {
	h := c.host
	h.mu.Lock()
	defer h.mu.Unlock()
	if proxy != c.proxy {
		return 0, Denied
	}
	if s := h.checkQueue(c.id, c.gen, 0, 1); s != OK {
		return 0, s
	}
	d := h.devices[c.id-1]
	if d.Type != 2 {
		return 0, Unsupported
	}
	if _, exists := c.tokens[call.Session]; !exists || (!cleanup && !c.activeToken(call.Session)) {
		return 0, Denied
	}
	if len(call.Values) > 64 || uint64(len(call.Input)) > le.Uint64(d.Config[16:]) || uint64(call.OutputCapacity) > le.Uint64(d.Config[24:]) {
		return 0, Invalid
	}
	if c.serial == ^uint64(0) {
		return 0, NoResource
	}
	if len(c.calls) >= int(d.queues[0].Depth) {
		return 0, Again
	}
	p := pendingCall{session: call.Session, method: call.Method, capacity: call.OutputCapacity}
	if call.Grant {
		if len(call.Values) < 16 {
			return 0, Invalid
		}
		p.flags = 1
		copy(p.operation[:], call.Values)
	}
	frame := make([]byte, 64+len(call.Values)+len(call.Input))
	copy(frame, "KHR1")
	le.PutUint32(frame[4:], 1|1<<16)
	putWords(frame[8:], le.Uint64(d.Config), c.serial+1, p.session)
	le.PutUint32(frame[32:], p.method)
	le.PutUint32(frame[36:], p.flags)
	le.PutUint32(frame[40:], uint32(len(call.Values)))
	le.PutUint32(frame[44:], uint32(len(call.Input)))
	le.PutUint32(frame[48:], p.capacity)
	copy(frame[64:], call.Values)
	copy(frame[64+len(call.Values):], call.Input)
	if _, s := c.copyChain(d, 0, frame); s != OK {
		return 0, s
	}
	c.serial++
	c.calls[c.serial] = p
	return c.serial, OK
}

// Collect consumes one response, in arbitrary completion order. Malformed
// replies isolate the channel and leave cleanup to the holder of the calls.
func (c *Channel) Collect() (Reply, Status) {
	return c.collect(false)
}
func (c *Channel) collect(proxy bool) (Reply, Status) {
	h := c.host
	h.mu.Lock()
	defer h.mu.Unlock()
	if proxy != c.proxy {
		return Reply{}, Denied
	}
	if s := h.checkQueue(c.id, c.gen, 1, 1); s != OK {
		return Reply{}, s
	}
	d := h.devices[c.id-1]
	if d.Type != 2 {
		return Reply{}, Unsupported
	}
	frame := make([]byte, 128+le.Uint64(d.Config[24:]))
	n, s := c.copyChain(d, 1, frame)
	if s != OK {
		if s == Again && n == 0 {
			return Reply{}, s
		}
		d.state = isolated
		return Reply{}, Fault
	}
	reply, ok := c.decodeReply(frame[:n], le.Uint64(d.Config))
	if !ok {
		d.state = isolated
		return Reply{}, Fault
	}
	parent := c.calls[reply.Serial].session
	delete(c.calls, reply.Serial)
	if reply.Token != 0 {
		c.tokens[reply.Token] = grantToken{parent: parent}
	}
	return reply, OK
}

func (c *Channel) decodeReply(p []byte, gen uint64) (Reply, bool) {
	if len(p) < 64 || string(p[:4]) != "KHR1" || le.Uint32(p[4:]) != 1|2<<16 || le.Uint64(p[8:]) != gen {
		return Reply{}, false
	}
	r := Reply{Serial: le.Uint64(p[16:]), Business: int32(le.Uint32(p[52:])), Token: le.Uint64(p[56:])}
	call, ok := c.calls[r.Serial]
	if !ok || le.Uint64(p[24:]) != call.session || le.Uint32(p[32:]) != call.method || le.Uint32(p[36:]) != call.flags || le.Uint32(p[44:]) != 0 {
		return Reply{}, false
	}
	values, out := le.Uint32(p[40:]), le.Uint32(p[48:])
	if values > 64 || out > call.capacity || uint64(len(p)) != 64+uint64(values)+uint64(out) || r.Business < 0 {
		return Reply{}, false
	}
	if r.Business > 0 {
		return r, values == 0 && out == 0 && r.Token == 0
	}
	if call.flags == 1 {
		_, used := c.tokens[r.Token]
		if r.Token == 0 || used || values < 16 || [16]byte(p[64:]) != call.operation {
			return Reply{}, false
		}
	} else if r.Token != 0 {
		return Reply{}, false
	}
	r.Values = p[64 : 64+values : 64+values]
	r.Output = p[64+values:]
	return r, true
}

// ConfirmGrant is invoked by the approved proxy after local installation.
// A closed token remains reserved until this channel generation ends.
func (c *Channel) ConfirmGrant(token uint64) Status {
	return c.confirmGrant(token, false)
}
func (c *Channel) confirmGrant(token uint64, proxy bool) Status {
	c.host.mu.Lock()
	defer c.host.mu.Unlock()
	if proxy != c.proxy {
		return Denied
	}
	if s := c.host.checkQueue(c.id, c.gen, 1, 1); s != OK {
		return s
	}
	u, exists := c.tokens[token]
	if !exists || u.active || u.closed || !c.activeToken(u.parent) {
		return Stale
	}
	u.active = true
	c.tokens[token] = u
	return OK
}

// RevokeGrant closes local admission for the session and every descendant,
// even if a grant reply is in flight. The proxy retains the remote close
// obligation until acknowledged or the channel generation is drained.
func (c *Channel) RevokeGrant(token uint64) Status {
	return c.revokeGrant(token, false)
}
func (c *Channel) revokeGrant(token uint64, proxy bool) Status {
	c.host.mu.Lock()
	defer c.host.mu.Unlock()
	if proxy != c.proxy {
		return Denied
	}
	if s := c.host.checkQueue(c.id, c.gen, 1, 1); s != OK {
		return s
	}
	u, ok := c.tokens[token]
	if !ok || u.closed {
		return Stale
	}
	u.closed = true
	c.tokens[token] = u
	return OK
}
