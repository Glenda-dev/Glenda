//go:build glendaguest

package guest

import "unsafe"

// One pre-authorized Portal listener and one live child at a time. The
// ordinary IP stack reserves local handles, but never opens a local TCP
// connection. C retains the backlog and the transport state. The controller
// posts only bytes actually received, and drains bounded outbound data.
type streamSlot struct {
	delayOption                               uint64
	enabled, listening, accepted, eof, closed bool
	listener, child, remote, peer             uint64
	in, out                                   [1024]byte
	rx, tx                                    uint64
}

var proxy streamSlot

const (
	denied      = ^uint64(12)
	unsupported = ^uint64(94)
	local       = uint64(0x0a410003)<<16 | 8080
)

func (s *streamSlot) handles(op, a, b uint64) bool {
	if !s.enabled || a == 0 || op == 1 || op == 13 || op == 14 || op == 15 {
		return false
	}
	return op == 3 && b == 8080 || a == s.listener || a == s.child
}

// The gateway rejects methods >= 64. Only direct calls by the signed
// embedded controller reach this interface, outside resident dispatch.
func (s *streamSlot) control(op, id, n uint64, buf *[frame]byte) uint64 {
	switch op {
	case 64:
		if s.enabled || id != 0 || n != 0 {
			return denied
		}
		s.enabled = true
		return 0
	case 65:
		if !s.listening {
			return again
		}
		return s.listener
	case 66:
		if !s.listening || id == 0 || s.remote != 0 || n>>48 != 0 || uint16(n) == 0 {
			return denied
		}
		s.remote, s.peer = id, n
		return 0
	}
	if id == 0 || id != s.remote {
		return denied
	}
	switch op {
	case 67:
		if s.closed || s.eof || n == 0 || n > 1024-s.rx {
			return denied
		}
		for i := uint64(0); i < n; i++ {
			s.in[s.rx+i] = buf[i]
		}
		s.rx += n
		return n
	case 68:
		if n == 0 || n > 1024 {
			return invalid
		}
		if s.tx == 0 {
			return again
		}
		if n > s.tx {
			n = s.tx
		}
		for i := uint64(0); i < n; i++ {
			buf[i] = s.out[i]
		}
		s.tx -= n
		for i := uint64(0); i < s.tx; i++ {
			s.out[i] = s.out[n+i]
		}
		return n
	case 69:
		if s.closed || s.eof {
			return denied
		}
		s.eof = true
		return 0
	case 71:
		// 0 means unchanged, 1/2 request NODELAY off/on. The controller
		// aborts the trial on failure, never retries with a new stream.
		v := s.delayOption
		s.delayOption = 0
		return v
	case 70:
		if !s.closed || s.tx != 0 || s.delayOption != 0 {
			return again
		}
		id := s.child
		s.remote, s.child, s.peer, s.rx = 0, 0, 0, 0
		s.accepted, s.closed, s.eof = false, false, false
		return id
	}
	return invalid
}

func (s *streamSlot) socket(p *page, op, a, b, c, d uint64, buf *[frame]byte) uint64 {
	if op == 3 && b == 8080 && s.listener == 0 {
		// Only stream slots support TCP_NODELAY.
		if int64(p.call(17, a, 1, 0, 0)) < 0 {
			return unsupported
		}
		r := p.call(op, a, b, c, d)
		if r == 0 {
			s.listener = a
		}
		return r
	}
	if a == s.listener && a != 0 {
		switch op {
		case 2:
			s.listener, s.listening = 0, false
		case 7:
			if s.remote != 0 && !s.accepted {
				return b & 1
			}
			return 0
		case 11:
			s.listening = true
			return 0
		case 12:
			if !s.listening {
				return invalid
			}
			if s.remote == 0 || s.accepted {
				return again
			}
			r := p.call(1, 1, 0, 0, 0)
			if int64(r) > 0 {
				s.child, s.accepted = r, true
			}
			return r
		case 8, 9:
		default:
			return unsupported
		}
	} else if a == s.child && a != 0 && !s.closed {
		switch op {
		case 2:
			s.closed = true
		case 5:
			if d & ^uint64(0xc040) != 0 || c != 0 {
				return unsupported
			}
			if b > p[3] {
				return invalid
			}
			if b != 0 && s.tx == 1024 {
				return again
			}
			if b > 1024-s.tx {
				b = 1024 - s.tx
			}
			for i := uint64(0); i < b; i++ {
				s.out[s.tx+i] = buf[i]
			}
			s.tx += b
			return b
		case 6:
			if c & ^uint64(354) != 0 {
				return unsupported
			}
			if b > p[3]-8 {
				return invalid
			}
			if b == 0 {
				return 0
			}
			if s.rx == 0 && !s.eof {
				return again
			}
			dest := p[2] + b
			tail := (*[8]byte)(*(*unsafe.Pointer)(unsafe.Pointer(&dest)))
			for i := uint64(0); i < 8; i++ {
				tail[i] = byte(s.peer >> (i * 8))
			}
			if b > s.rx {
				b = s.rx
			}
			for i := uint64(0); i < b; i++ {
				buf[i] = s.in[i]
			}
			if c&2 == 0 {
				s.rx -= b
				for i := uint64(0); i < s.rx; i++ {
					s.in[i] = s.in[b+i]
				}
			}
			return b
		case 7:
			var bits uint64
			if s.rx != 0 {
				bits |= 1
			}
			if s.eof {
				bits |= 0x2001
			}
			if s.tx < 1024 {
				bits |= 4
			}
			return bits & b
		case 8:
			if b != 0 {
				return s.peer
			}
			return local
		case 18:
			return s.rx
		case 16, 17:
			if b != 1 {
				return unsupported
			}
			r := p.call(op, a, b, c, d)
			if op == 16 && int64(r) >= 0 {
				s.delayOption = 1
				if c != 0 {
					s.delayOption = 2
				}
			}
			return r
		case 9:
		default:
			return unsupported
		}
	}
	return p.call(op, a, b, c, d)
}
