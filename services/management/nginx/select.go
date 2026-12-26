package nginx

import (
	"context"
	"glenda/services/network/portal"
)

// Resolve all three input sets once. The provider sees ordered remote
// descriptors and requested events only, never client memory addresses.
func (s *Service) selectNow(ctx context.Context, q operation, m Memory, p []byte) (Reply, error) {
	errno := func(code uint64) (Reply, error) { return Reply{Business: code}, nil }
	n, form := le.Uint32(p[8:]), le.Uint32(p[52:])
	if n > 1024 || form > 1 {
		return errno(invalid)
	}
	if n <= FirstFD || q.pid != s.cfg.Worker {
		return Reply{Forwarded: true}, m.ForwardLocal()
	}
	if addr := le.Uint64(p[44:]); addr != 0 {
		if form != 1 {
			return errno(invalid)
		}
		b, e := get(m, addr, 16)
		if e != nil {
			return errno(14)
		}
		if le.Uint64(b) != 0 {
			return errno(unsupported)
		}
	}
	to := le.Uint64(p[36:])
	if to == 0 {
		return errno(unsupported)
	}
	b, e := get(m, to, 16)
	if e != nil {
		return errno(14)
	}
	if le.Uint64(b) != 0 || le.Uint64(b[8:]) != 0 {
		return errno(unsupported)
	}
	var addrs [3]uint64
	var in, out [3][]byte
	for i := range addrs {
		addrs[i] = le.Uint64(p[12+8*i:])
		if addrs[i] == 0 {
			continue
		}
		in[i], e = get(m, addrs[i], (n+63)/64*8)
		if e != nil {
			return errno(14)
		}
		out[i] = make([]byte, len(in[i]))
	}
	var masks [FirstFD + 64]uint32
	for fd := uint32(0); fd < n; fd++ {
		var mask uint32
		for i, flag := range [3]uint32{1, 4, 2} {
			if in[i] != nil && in[i][fd/8]&(1<<(fd%8)) != 0 {
				mask |= flag
			}
		}
		if mask == 0 {
			continue
		}
		if fd >= FirstFD+64 {
			return errno(badfd)
		}
		masks[fd] = mask
		if fd >= FirstFD {
			q.in = le.AppendUint64(q.in, uint64(fd)|uint64(mask)<<32)
		}
	}
	if len(q.in) == 0 {
		return Reply{Forwarded: true}, m.ForwardLocal()
	}
	q.limit = uint32(len(q.in))
	var a answer
	if s.cfg.Local == 2 {
		a = s.authority.execute(ctx, q)
		if s.authority.uncertain.Load() {
			return Reply{}, portal.RemoteError(-20)
		}
	} else {
		a, e = s.call(ctx, q)
		if e != nil {
			return Reply{}, e
		}
	}
	if a.code != 0 {
		return errno(a.code)
	}
	if len(a.out) != len(q.in) {
		return Reply{}, portal.ErrProtocol
	}
	var count uint64
	for fd, mask := range masks {
		if mask == 0 {
			continue
		}
		var ready uint32
		if fd < FirstFD {
			ready, e = m.PollLocal(int32(fd), mask)
			if e != nil {
				return errno(14)
			}
		} else {
			ready = uint32(le.Uint16(a.out[6:]))
			a.out = a.out[8:]
		}
		if ready&32 != 0 {
			return errno(badfd)
		}
		for i, flag := range [3]uint32{1 | 8 | 16, 4 | 8, 2} {
			bit := byte(1 << (fd % 8))
			if in[i] != nil && in[i][fd/8]&bit != 0 && ready&flag != 0 {
				out[i][fd/8] |= bit
				count++
			}
		}
	}
	for i := range addrs {
		if addrs[i] != 0 && m.WriteAt(addrs[i], out[i]) != nil {
			return errno(14)
		}
	}
	return Reply{Value: count}, nil
}
