package nginx

import (
	"bytes"
	"context"
	"glenda/services/network/portal"
	"strings"
	"time"
)

func get(m Memory, va uint64, n uint32) ([]byte, error) {
	if n == 0 {
		return nil, nil
	}
	if n > maximum || va == 0 || va > ^uint64(0)-uint64(n) {
		return nil, portal.ErrDenied
	}
	b := make([]byte, n)
	return b, m.ReadAt(va, b)
}
func path(m Memory, va uint64) (string, error) {
	var b []byte
	for len(b) < 4096 {
		n := min(4096-int(va&4095), 4096-len(b))
		p, e := get(m, va, uint32(n))
		if e != nil {
			return "", e
		}
		if i := bytes.IndexByte(p, 0); i >= 0 {
			return string(append(b, p[:i]...)), nil
		}
		b = append(b, p...)
		va += uint64(n)
	}
	return "", portal.ErrProtocol
}
func gather(m Memory, va, n uint64) ([]byte, error) {
	if n > 1024 {
		return nil, portal.ErrProtocol
	}
	b, e := get(m, va, uint32(n)*16)
	if e != nil {
		return nil, e
	}
	var out []byte
	for len(b) > 0 && len(out) < maximum {
		x, e := get(m, le.Uint64(b), uint32(min(le.Uint64(b[8:]), uint64(maximum-len(out)))))
		if e != nil {
			return nil, e
		}
		out = append(out, x...)
		b = b[16:]
	}
	return out, nil
}
func (s *Service) Handle(ctx context.Context, r Request, m Memory) (Reply, error) {
	local := func() (Reply, error) { return Reply{Forwarded: true}, m.ForwardLocal() }
	errno := func(e uint64) (Reply, error) { return Reply{Business: e}, nil }
	p := r.Payload
	if len(p) < 12 || len(p) > 64 || le.Uint64(p) != r.Handle || r.Ticket == 0 || !s.cfg.Admit() {
		return errno(denied)
	}
	if r.Handle >= wordHandle {
		return s.waitAdapter(ctx, r, m)
	}
	u := func(i int) uint64 { return uint64(le.Uint32(p[i:])) }
	w := func(i int) uint64 { return le.Uint64(p[i:]) }
	q := operation{identity: identity{r.PID, r.TID, r.Handle}, method: r.Method, sender: s.cfg.Local}
	v := &q.arg
	v[0] = u(8)
	fd := v[0]
	high := fd >= FirstFD && fd < FirstFD+64
	var dst, length, offset uint64
	var truncated uint32
	var pollRows []byte
	var e error
	size := uint64(16)
	if s.cfg.Machine == 62 {
		size = 12
	}
	n := len(p)
	switch r.Handle {
	case 3:
		return s.limit(r, m), nil
	case Clock:
		if r.Method != 1 || n != 32 || v[0] > 1 || w(20) != 0 || u(28) < 1 || u(28) > 2 {
			return errno(invalid)
		}
		dst = w(12)
	case Files:
		if r.Method != 3 && r.Method != 23 && !high {
			return local()
		}
		switch {
		case r.Method == 3 && n == 40 || r.Method == 23 && n == 40:
			if r.Method == 3 {
				if w(32) != 0 {
					return errno(invalid)
				}
				v[1] = w(20)
			} else {
				v[1], v[2], dst, q.limit = u(20), u(36), w(28), 256
			}
			if v[2] != 1 {
				name, err := path(m, w(12))
				if err != nil {
					return errno(14)
				}
				if name != "" || !high {
					if !strings.HasPrefix(name, "/usr/local/nginx/html/") && name != "/usr/local/nginx/html" {
						return local()
					}
					name = strings.TrimSuffix(strings.TrimPrefix(name, "/usr/local/nginx/"), "/")
					if !filePath(name) {
						return errno(denied)
					}
					q.in = []byte(name)
				} else if v[1]&0x1000 == 0 {
					return errno(2)
				}
			} else if !high {
				return local()
			}
		case r.Method == 1 && n == 28 || r.Method == 9 && n == 36:
			dst, q.limit = w(12), bound(w(20))
			if n == 36 {
				v[1] = w(28)
			}
		case r.Method == 2 && n == 28:
			q.in, e = get(m, w(12), bound(w(20)))
		case r.Method == 4 && n == 12:
		case r.Method == 6 && n == 24:
			v[1], v[2], v[3] = u(12), u(16), u(20)
		case r.Method == 8 && n == 24:
			v[1], v[2] = w(12), u(20)
		case r.Method == 11 && n == 40 && u(36) == 1 && u(32) == 0:
			q.in, e = gather(m, w(12), u(20))
		case r.Method == 12 && n == 48 && w(24) == 0 && w(40) == 0:
			offset, v[1], v[4] = w(12), u(20), w(32)
			if offset != 0 {
				b, err := get(m, offset, 8)
				if err != nil || m.WriteAt(offset, b) != nil {
					return errno(14)
				}
				v[2], v[3] = le.Uint64(b), 1
			}
		case r.Method == 14 && n == 24 && u(12) >= 1 && u(12) <= 4:
			v[1], v[2] = u(12), u(16)
		case r.Method == 15 && n == 28 && w(12) == 0x5421:
			b, err := get(m, w(20), 4)
			if err != nil {
				return errno(14)
			}
			v[1], v[2] = w(12), uint64(le.Uint32(b))
		default:
			return errno(unsupported)
		}
	case Socket:
		if !high && (r.Method != 1 || fd != 2) && !(r.Method == 2 && n == 28 && fd == 1 && u(12)&^0x80000 == nonblock|2 && r.PID == s.cfg.Worker) {
			return local()
		}
		switch {
		case r.Method == 1 && n == 20:
			v[1], v[2] = u(12), u(16)
		case r.Method == 2 && n == 28:
			v[1], v[2], dst, q.limit = u(12), u(16), w(20), 8
			pair, err := get(m, dst, 8)
			if err != nil || m.WriteAt(dst, pair) != nil {
				return errno(14)
			}
		case r.Method == 3 && n == 24 && u(20) == 16:
			q.in, e = get(m, w(12), 16)
		case (r.Method == 5 || r.Method == 13) && n == 16:
			v[1] = u(12)
		case (r.Method == 6 || r.Method == 7) && n == 32:
			v[1] = u(28)
			if w(12) != 0 {
				dst, length, q.limit = w(12), w(20), 16
				if length == 0 {
					return errno(14)
				}
			}
		case r.Method == 8 && n == 40:
			v[1], v[2], v[3] = u(12), u(16), u(36)
			if v[3] == 0 && w(28) >= 4 {
				b, err := get(m, w(20), 4)
				if err != nil {
					return errno(14)
				}
				v[4] = uint64(le.Uint32(b))
			} else if v[3] == 1 && w(28) != 0 {
				dst, length, q.limit = w(20), w(28), 4
			} else {
				return errno(invalid)
			}
		case (r.Method == 9 && n == 44 && u(28)&^0x4040 == 0 || r.Method == 10 && n == 48 && u(28)&^0x62 == 0) && w(32) == 0:
			if r.Method == 9 {
				q.in, e = get(m, w(12), bound(w(20)))
			} else {
				v[1] = u(28)
				dst, q.limit = w(12), bound(w(20))
			}
		default:
			return errno(unsupported)
		}
	case Wait:
		switch {
		case r.Method == 1 && n == 20:
			if q.pid != s.cfg.Worker || u(16)&nonblock == 0 {
				return local()
			}
			dst, q.limit, v[0] = w(8), 8, u(16)
			// Validate the actual user pair before allocating either end.
			pair, err := get(m, dst, 8)
			if err != nil || m.WriteAt(dst, pair) != nil {
				return errno(14)
			}
		case r.Method == 2 && n == 52:
			if q.pid != s.cfg.Worker || w(16) == 0 || w(16) > 128 || u(48) > 1 {
				return local()
			}
			dst, q.limit = w(8), uint32(w(16))*8
			pollRows, e = get(m, dst, q.limit)
			if e != nil {
				return errno(14)
			}
			q.in = bytes.Clone(pollRows)
			remote := false
			for i := 0; i < len(q.in); i += 8 {
				f := le.Uint32(q.in[i:])
				le.PutUint16(q.in[i+6:], 0)
				if f >= FirstFD && f < FirstFD+64 {
					remote = true
				} else {
					le.PutUint32(q.in[i:], ^uint32(0))
				}
			}
			if !remote {
				return local()
			}
			if w(32) != 0 || u(48) == 1 && w(24) == 0 {
				return errno(unsupported)
			}
			if u(48) == 1 {
				t, err := get(m, w(24), 16)
				if err != nil {
					return errno(14)
				}
				if le.Uint64(t) != 0 || le.Uint64(t[8:]) != 0 {
					return errno(unsupported)
				}
			} else if w(24) != 0 {
				return errno(unsupported)
			}
			v[0] = 0
		case r.Method == 3 && n == 56:
			return s.selectNow(ctx, q, m, p)
		case r.Method == 4 && n == 20 && u(16) == 1:
		case r.Method == 5 && n == 28 && high:
			v[1], v[2] = u(12), u(16)
			if v[1] != 2 {
				b, err := get(m, w(20), uint32(size))
				if err != nil {
					return errno(14)
				}
				v[3], v[4] = uint64(le.Uint32(b)), le.Uint64(b[size-8:])
			}
		case r.Method == 6 && n == 52 && high && u(48) == 1 && w(32) == 0:
			dst, q.limit, v[1] = w(12), bound(u(20)*size), u(24)
			if u(20) == 0 || int32(u(20)) < 0 {
				return errno(invalid)
			}
		case r.Method == 7 && n == 44 && q.pid == s.cfg.Worker:
			v[0], e = m.Key(w(8))
			v[1], v[2] = u(16), u(20)
			switch v[1] &^ 128 {
			case 0:
				v[3] = ^uint64(0)
				if w(24) != 0 {
					b, err := get(m, w(24), 16)
					if err != nil {
						return errno(14)
					}
					sec, ns := le.Uint64(b), le.Uint64(b[8:])
					if sec > 9223372035 || ns >= 1e9 {
						return errno(invalid)
					}
					v[3] = sec*1e9 + ns
				}
			case 1:
			case 3, 4:
				if e == nil {
					v[4], e = m.Key(w(32))
				}
				v[3], v[5] = u(24), u(40)
			default:
				return errno(unsupported)
			}
		case r.Method == 10 && n == 16:
			v[1] = u(12)
		default:
			if high && (r.Method == 5 || r.Method == 6) {
				return errno(invalid)
			}
			return local()
		}
	default:
		return local()
	}
	if e != nil {
		return errno(14)
	}
	if length != 0 {
		b, err := get(m, length, 4)
		if err != nil {
			return errno(14)
		}
		truncated = le.Uint32(b)
	}
	deadline := time.Now().Add(time.Duration(v[1]) * time.Millisecond)
	var a answer
	for {
		wait := q.h == Wait && q.method == 6
		if wait {
			q.in = nil
			s.localMu.Lock()
			for f, mask := range s.local {
				ready, err := m.PollLocal(f, mask)
				if err != nil {
					s.localMu.Unlock()
					return Reply{}, err
				}
				if ready == 0 {
					continue
				}
				q.in = le.AppendUint32(q.in, uint32(f))
				q.in = le.AppendUint32(q.in, ready)
			}
			s.localMu.Unlock()
		}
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
		if !wait || a.code != 0 || a.value != 0 || int32(u(24)) >= 0 && !time.Now().Before(deadline) {
			break
		}
		if int32(u(24)) >= 0 {
			v[1] = uint64(max(0, time.Until(deadline).Milliseconds()))
		}
	}
	if s.authority.traceCopies && (q.h == Files && (r.Method == 2 || r.Method == 11) || q.h == Socket && r.Method == 9) && len(q.in) != 0 {
		s.cfg.Log("GLENDA:COPY from-user node=%d ticket=%d tid=%d h=%d method=%d bytes=%d accepted=%d errno=%d", s.cfg.Local, r.Ticket, r.TID, q.h, r.Method, len(q.in), a.value, a.code)
	}
	if a.code != 0 {
		return errno(a.code)
	}
	if len(a.out) > int(q.limit) {
		return Reply{}, portal.ErrProtocol
	}
	if pollRows != nil {
		if len(a.out) != len(pollRows) {
			return Reply{}, portal.ErrProtocol
		}
		a.value = 0
		for i := 0; i < len(pollRows); i += 8 {
			fd := int32(le.Uint32(pollRows[i:]))
			mask := uint32(le.Uint16(pollRows[i+4:]))
			revents := uint32(le.Uint16(a.out[i+6:]))
			if fd >= 0 && fd < FirstFD {
				revents, e = m.PollLocal(fd, mask)
				if e != nil {
					return errno(14)
				}
			} else if fd >= FirstFD+64 {
				revents = 32
			}
			if revents != 0 {
				a.value++
			}
			le.PutUint16(pollRows[i+6:], uint16(revents))
		}
		a.out = pollRows
	}
	if q.h == Clock {
		var record [16]byte
		le.PutUint64(record[:], a.value/1e9)
		sub := a.value % 1e9
		if u(28) == 1 {
			sub /= 1000
		}
		le.PutUint64(record[8:], sub)
		if m.WriteAt(dst, record[:]) != nil {
			return errno(14)
		}
		return Reply{}, nil
	}
	if q.h == Wait && q.method == 5 && v[2] < FirstFD {
		s.localMu.Lock()
		if v[1] == 2 {
			delete(s.local, int32(v[2]))
		} else {
			s.local[int32(v[2])] = uint32(v[3])
		}
		s.localMu.Unlock()
	}
	if length != 0 {
		if m.WriteAt(length, le.AppendUint32(nil, uint32(len(a.out)))) != nil {
			return errno(14)
		}
		a.out = a.out[:min(int(truncated), len(a.out))]
	}
	if len(a.out) > 0 && m.WriteAt(dst, a.out) != nil {
		return errno(14)
	}
	if s.authority.traceCopies && len(a.out) != 0 && (q.h == Files && (r.Method == 1 || r.Method == 9) || q.h == Socket && r.Method == 10) {
		s.cfg.Log("GLENDA:COPY to-user node=%d ticket=%d tid=%d h=%d method=%d bytes=%d", s.cfg.Local, r.Ticket, r.TID, q.h, r.Method, len(a.out))
	}
	if offset != 0 && m.WriteAt(offset, le.AppendUint64(nil, v[2]+a.value)) != nil {
		return errno(14)
	}
	return Reply{Value: a.value}, nil
}
