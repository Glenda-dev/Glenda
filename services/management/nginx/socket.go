package nginx

import (
	"context"
	"encoding/binary"
	"errors"
	"glenda/services/network/network/stream"
	"io"
	"net"
	"net/netip"
)

func (a *authority) send(ctx context.Context, d *descriptor, b []byte) answer {
	if d.kind != conn {
		return fail(badfd)
	}
	if d.limited() {
		return fail(again)
	}
	if d.capped {
		b = b[:min(uint64(len(b)), initialCredit-d.sent)]
	}
	var n int
	var e error
	if a.evacuating {
		fast, ok := a.tcp.(interface {
			TrySend(context.Context, uint64, []byte) (int, error)
		})
		if !ok {
			return fail(unsupported)
		}
		n, e = fast.TrySend(ctx, d.id, b)
	} else {
		n, e = a.tcp.Send(ctx, d.id, b)
	}
	if n < 0 || n > len(b) || (n == 0 && e != nil && !errors.Is(e, stream.ErrAgain) && !errors.Is(e, net.ErrClosed)) {
		// No new send can stand in for an uncertain previous external write.
		// Freeze the provider and veto withdrawal until the holder reconciles.
		a.uncertain.Store(true)
		a.cfg.Log("GLENDA:WEB uncertain tcp=%d object=%d prior=%d status=%v", d.id, d.object, d.sent, e)
		return fail(5)
	}
	if a.evacuating {
		a.cfg.Log("GLENDA:WEB tcp=%d object=%d prior=%d attempted=%d prefix=%d status=%v", d.id, d.object, d.sent, len(b), n, e)
	}
	d.sent += uint64(n)
	if n == 0 && e != nil {
		d.edge++
		return ioerr(e)
	}
	if n < len(b) {
		d.edge++
	}
	return ok(uint64(n))
}
func (a *authority) receive(ctx context.Context, d *descriptor, n uint32) answer {
	return a.receiveFlags(ctx, d, n, 0)
}
func (a *authority) receiveFlags(ctx context.Context, d *descriptor, n uint32, flags uint64) answer {
	if d.kind != conn {
		return fail(badfd)
	}
	b := make([]byte, n)
	mode := uint32(stream.Nonblock)
	if flags&^uint64(0x42) != 0 {
		return fail(unsupported)
	}
	if flags&2 != 0 {
		mode |= stream.Peek
	}
	nr, e := a.tcp.Receive(ctx, d.id, mode, b)
	if a.evacuating && nr == 0 && e == io.EOF {
		a.cfg.Log("GLENDA:WEB eof tcp=%d object=%d want=%d", d.id, d.object, n)
	}
	if a.evacuating && (nr > 0 || flags&2 != 0) {
		a.cfg.Log("GLENDA:WEB receive tcp=%d object=%d want=%d peek=%t received=%d", d.id, d.object, n, flags&2 != 0, nr)
	}
	d.edge++
	return data(b, nr, e)
}
func address(p netip.AddrPort) []byte {
	b := make([]byte, 16)
	b[0] = 2
	binary.BigEndian.PutUint16(b[2:], p.Port())
	copy(b[4:], p.Addr().AsSlice())
	return b
}

var local = netip.MustParseAddrPort("0.0.0.0:8080")

func (a *authority) socket(ctx context.Context, q operation, d *descriptor) answer {
	v := q.arg
	if q.method == 1 {
		if v[0] != 2 || v[1]&^0x80800 != 1 || v[2] != 0 && v[2] != 6 {
			return fail(97)
		}
		return a.install(&descriptor{kind: listener, flags: uint32(v[1]&0x80800) | 2})
	}
	if q.method == 2 {
		return a.datagramPair(q)
	}
	if d != nil && d.kind == datagram {
		switch q.method {
		case 8:
			if v[1] == 1 && v[2] == 3 && v[3] == 1 && q.limit == 4 {
				return answer{out: le.AppendUint32(nil, 2)}
			}
		case 9:
			return d.writePacket(q.in)
		case 10:
			return a.readPacket(d, q.limit, v[1])
		}
		return fail(unsupported)
	}
	if d == nil || d.kind != listener && d.kind != conn {
		return fail(badfd)
	}
	switch q.method {
	case 3:
		if d.kind != listener || d.bound || len(q.in) != 16 || string(q.in[:8]) != string(address(local)[:8]) {
			return fail(denied)
		}
		for _, f := range a.fds {
			if f.kind == listener && f.bound {
				return fail(98)
			}
		}
		d.bound = true
		d.address = local
		return ok(0)
	case 5:
		if !d.bound {
			return fail(invalid)
		}
		if _, e := a.tcp.Poll(ctx, 0, stream.Readable); e != nil {
			return ioerr(e)
		}
		d.listening = true
		return ok(0)
	case 6:
		if !d.listening || v[1]&^0x80800 != 0 {
			return fail(invalid)
		}
		id, e := a.tcp.Accept(ctx, stream.Nonblock)
		d.edge++
		if e != nil {
			return ioerr(e)
		}
		p, e := a.tcp.Peer(ctx, id)
		if e != nil || !p.Addr().Is4() {
			a.tcp.Close(ctx, id)
			return ioerr(e)
		}
		r := a.install(&descriptor{kind: conn, id: id, address: p, flags: uint32(v[1]) | 2})
		if r.code != 0 {
			a.tcp.Close(ctx, id)
		} else if q.limit != 0 {
			r.out = address(p)
		}
		if r.code == 0 {
			a.onAccept(a.fds[uint32(r.value)])
		}
		a.cfg.Log("GLENDA:NGINX accept pid=%d tid=%d tcp=%d fd=%d peer=%v", q.pid, q.tid, id, r.value, p)
		return r
	case 7:
		if v[1] == 0 {
			return answer{out: address(local)}
		}
		if d.kind != conn {
			return fail(107)
		}
		return answer{out: address(d.address)}
	case 8:
		level, name := v[1], v[2]
		if level == 1 && name == 3 && v[3] == 1 { // SO_TYPE, all deployed IPv4 sockets are streams.
			return answer{out: le.AppendUint32(nil, 1)}
		}
		key := level<<32 | name
		if !(level == 1 && (name == 2 || name == 15) && d.kind == listener || level == 6 && name == 1 && d.kind == conn) {
			return fail(92)
		}
		if v[3] == 1 {
			return answer{out: le.AppendUint32(nil, d.options[key])}
		}
		if v[3] != 0 {
			return fail(invalid)
		}
		if level == 6 {
			if e := a.tcp.SetNoDelay(ctx, d.id, v[4] != 0); e != nil {
				return ioerr(e)
			}
		}
		if d.options == nil {
			d.options = map[uint64]uint32{}
		}
		d.options[key] = uint32(v[4])
		return ok(0)
	case 9:
		return a.send(ctx, d, q.in)
	case 10:
		return a.receiveFlags(ctx, d, q.limit, v[1])
	case 13:
		if d.kind == conn {
			if e := a.tcp.Shutdown(ctx, d.id, uint32(v[1])); e != nil {
				return ioerr(e)
			}
			return ok(0)
		}
	}
	return fail(unsupported)
}
