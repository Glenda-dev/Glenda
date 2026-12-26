package nginx

// P17 reports the exclusive descriptor bound for this deployed process.
// Low slots belong to the local Unix files service. The 64 high slots are
// backed by B. A bound confers no rights to use any particular descriptor.
func (s *Service) limit(r Request, m Memory) Reply {
	k := identity{r.PID, r.TID, r.Handle}
	if !s.cfg.thread(k) && !(s.cfg.Local == 2 && k.pid == s.cfg.Worker &&
		k.tid > s.cfg.Worker+2 && k.tid <= 64 && s.authority.localWorker()) {
		return Reply{Business: denied}
	}
	if r.Method != 17 || len(r.Payload) != 32 {
		return Reply{Business: invalid}
	}
	p := r.Payload
	if id := le.Uint32(p[8:]); id != 0 && uint64(id) != r.PID {
		return Reply{Business: 3}
	}
	if le.Uint32(p[12:]) != 7 {
		return Reply{Business: unsupported}
	}
	if le.Uint64(p[16:]) != 0 {
		return Reply{Business: 1}
	}
	if va := le.Uint64(p[24:]); va != 0 {
		var pair [16]byte
		le.PutUint64(pair[:8], FirstFD+64)
		le.PutUint64(pair[8:], FirstFD+64)
		if m.WriteAt(va, pair[:]) != nil {
			return Reply{Business: 14}
		}
	}
	return Reply{}
}
