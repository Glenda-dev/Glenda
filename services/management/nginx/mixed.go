package nginx

import (
	w "glenda/services/management/wait"
)

// Each caller retains only the original low-slot interests. The provider
// is authoritative for all captured open identities and terminal outcomes.
type boundPoller interface {
	PollBound(int32, uint32) (uint64, error)
}
type localVector struct {
	op   w.Op
	asks []uint64
}

func (v levelVector) low() []uint64 {
	var asks []uint64
	for i := uint32(0); i < FirstFD; i++ {
		if s := v[i]; s != nil {
			asks = append(asks, uint64(i)|uint64(s.ask)<<32)
		}
	}
	return asks
}

func observeLocal(mem Memory, asks []uint64) ([]byte, error) {
	if len(asks) == 0 {
		return nil, nil
	}
	m, ok := mem.(boundPoller)
	if !ok {
		return nil, w.Denied
	}
	var out []byte
	for _, entry := range asks {
		observed, err := m.PollBound(int32(entry), uint32(entry>>32))
		if err != nil {
			return nil, err
		}
		out = le.AppendUint64(le.AppendUint64(out, entry), observed)
	}
	return out, nil
}

func (s *Service) lowVector(tid uint64, op w.Op) []uint64 {
	if s.cfg.Local == 2 {
		reg := &s.authority.waits
		reg.mu.Lock()
		defer reg.mu.Unlock()
		if p := reg.ports[tid]; p != nil && (!op.Valid() || p.op == op) && p.levels != nil {
			return p.levels.low()
		}
		return nil
	}
	s.localMu.Lock()
	defer s.localMu.Unlock()
	if old := s.vectors[tid]; !op.Valid() || old.op == op {
		return old.asks
	}
	return nil
}

// The table is sorted, including invalid descriptors. Reject missing,
// duplicated, or augmented observations before publishing any change.
func (v levelVector) refresh(low []byte, initial bool) error {
	asks := v.low()
	if len(low) != 16*len(asks) {
		return w.Denied
	}
	for i, entry := range asks {
		row := low[16*i:]
		key, ready := le.Uint32(row[12:]), le.Uint32(row[8:])
		if le.Uint64(row) != entry || key > 0x7fffffff || key == 0 && ready != w.InvalidFD || ready&^uint32(0xffff) != 0 {
			return w.Denied
		}
	}
	for i, entry := range asks {
		row := low[16*i:]
		key, ready := le.Uint32(row[12:]), le.Uint32(row[8:])
		s := v[uint32(entry)]
		if initial {
			s.logical = key
		}
		if key != s.logical {
			ready = w.InvalidFD
		}
		if s.generation == 0 || s.value != ready {
			s.generation++
			s.value = ready
		}
	}
	return nil
}
