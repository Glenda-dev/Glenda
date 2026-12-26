package guest

// Only an idle, unnamed AF_UNIX/SOCK_STREAM pair may change carriers.
// Refuse unread data and in-flight control messages. 2046 and 2047 are
// private scratch shared only between the local socket and file providers.
var controlPair [2]uint64

func (p *page) control(buf loan) int64 {
	stage, mode := p[4], p[5]
	if p[3] < 16384 || p[2]&7 != 0 || stage != 4 && stage != 5 || mode != 1 && mode != 2 {
		return -22
	}
	b := (*[2048]uint64)(buf.base)
	if b[0] != 0x231434e47 || b[1] != stage {
		return -22
	}
	if mode == 2 {
		if stage == 4 {
			if controlPair[0] != 0 || controlPair[1] != 0 {
				return -16
			}
			a := allocate(1, 1)
			if a == nil {
				return -23
			}
			peer := allocate(1, 1)
			if peer == nil {
				a.id = 0
				return -23
			}
			a.peer, peer.peer = peer.id, a.id
			controlPair[0], controlPair[1] = a.id, peer.id
		}
		b[2046], b[2047] = controlPair[0], controlPair[1]
	}
	for k := 0; k < 2; k++ {
		s := find(b[2046+k])
		if s == nil || s.peer != b[2047-k] || s.peer == s.id || s.domain != 1 || s.kind != 1 || s.net != 0 || s.bound || s.used != 0 || s.count != 0 || s.total != 0 || s.shutdown != 0 || s.local.n != 0 || s.remote.n != 0 {
			return -16
		}
		i := 600 + k*16
		if mode == 1 {
			b[i], b[i+1], b[i+2] = s.peerCred.pid, s.peerCred.uid, s.peerCred.gid
			for j := range s.options {
				b[i+3+j] = s.options[j]
			}
		} else {
			if b[i] != 2 || b[i+1] != p[28] || b[i+2] != p[29] {
				return -13
			}
			s.peerCred = credential{b[i], b[i+1], b[i+2]}
			for j := range s.options {
				s.options[j] = b[i+3+j]
			}
		}
	}
	return 0
}
