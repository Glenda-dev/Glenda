package hosted

// Dispatch is called only by the provider on its registered stack.
// The protected bridge extracts the principal and session from the endpoint,
// then copies the checked, tightly packed arguments into words 4 through 11.
// One service instance serves one immutable plan, including across retries.
func (p *Plan) Dispatch(w *[32]uint64) Status {
	if w[1] == 0 || w[2] == 0 {
		return Denied
	}
	for i := 12; i < 32; i++ {
		if w[i] != 0 {
			return Denied
		}
	}
	k := Key{w[4], w[5]}
	if w[0] == 1 {
		if w[3] != 24 || w[7]|w[8]|w[9]|w[10]|w[11] != 0 {
			return Denied
		}
		if rc := p.Init(k, w[6]); rc != OK {
			return rc
		}
		p.principal = w[1]
		p.session = w[2]
		return OK
	}
	if !sameKey(p.key, k) || p.principal != w[1] || p.session != w[2] || p.closed {
		return Denied
	}
	var size uint64
	switch w[0] {
	case 2, 3:
		size = 40
	case 4:
		size = 64
	case 5, 7, 8:
		size = 56
	case 6, 9, 11:
		size = 48
	case 10, 12:
		size = 32
	case 13, 14:
		size = 16
	default:
		return Denied
	}
	if size != w[3] {
		return Denied
	}
	for i := 4 + size/8; i < 12; i++ {
		if w[i] != 0 {
			return Denied
		}
	}
	if w[0] == 13 {
		return p.Stop(k)
	}
	if w[0] == 14 {
		if !p.Drained() {
			return Busy
		}
		p.closed = true
		return OK
	}
	t := Task{k, w[6], w[7]}
	a, b, c, d := w[8], w[9], w[10], w[11]
	if w[0] == 2 {
		return p.Register(t, a)
	}
	s := p.lookup(t)
	if s == nil {
		return Stale
	}
	f := Fault{t, b, a}
	switch w[0] {
	case 3:
		r, rc := p.Select(t, a)
		w[12] = r.Decision
		return rc
	case 4:
		_, rc := p.Return(Permit{t, s.cpu, a}, b, c, d)
		return rc
	case 5:
		return p.Complete(f, c)
	case 6:
		r, rc := p.Prepare(f, a)
		if rc != OK {
			return rc
		}
		w[13] = r.Seen
		w[14] = r.Value
		w[15] = 2
		if r.Terminate {
			w[15] = 3
		}
		return OK
	case 7, 9:
		if !sameFault(s.attempt.Fault, f) {
			return Stale
		}
		if w[0] == 7 {
			return p.Again(s.attempt, c)
		}
		return p.Commit(s.attempt)
	case 8:
		return p.Refresh(f, a, c)
	case 10:
		return p.Stopped(t)
	case 11:
		return p.Moved(t, a, b)
	case 12:
		return p.Exit(t)
	}
	return Denied
}
