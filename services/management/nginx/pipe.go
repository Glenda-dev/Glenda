package nginx

import (
	"context"
	w "glenda/services/management/wait"
)

const (
	pipeCapacity = 8192
	pipeAtomic   = 4096
	nonblock     = 0x800
)

// Both descriptors refer to the same byte queue in the process's FD
// authority. Only final close of an open description releases its endpoint.
type queueEnd struct {
	queue  *w.Channel
	writer bool
	owner  uint64
	peer   *descriptor
}

func (a *authority) makePipe(q operation) answer {
	flags := q.arg[0]
	if q.pid != a.cfg.Worker {
		return fail(denied)
	}
	if flags&^uint64(nonblock|0x80000) != 0 || flags&nonblock == 0 || q.limit != 8 {
		return fail(invalid)
	}
	if len(a.fds) > 62 {
		return fail(24)
	}
	ch, e := w.NewChannel(w.PipeBytes, ref(9, a.objects+1), pipeCapacity, pipeAtomic)
	if e != nil {
		return fail(invalid)
	}
	r := &descriptor{kind: pipe, flags: uint32(flags)}
	d := &descriptor{kind: pipe, flags: uint32(flags) | 1}
	r.end = &queueEnd{queue: ch, owner: q.pid, peer: d}
	d.end = &queueEnd{queue: ch, owner: q.pid, writer: true, peer: r}
	read, write := a.install(r), a.install(d)
	out := le.AppendUint32(le.AppendUint32(nil, uint32(read.value)), uint32(write.value))
	a.cfg.Log("GLENDA:WEB pipe pid=%d read=%d write=%d object=%d", q.pid, read.value, write.value, r.object)
	return answer{out: out}
}

func (d *descriptor) pipeReady(mask uint32) uint32 {
	n, space, reader, writer := d.end.queue.PipeStatus()
	var ready uint32
	if d.end.writer {
		if !reader {
			ready |= 8
		}
		if space >= pipeAtomic {
			ready |= mask & 4
		}
	} else {
		if !writer {
			ready |= 16
		}
		if n > 0 {
			ready |= mask & 1
		}
	}
	return ready
}
func (d *descriptor) pipeRead(n uint32) answer {
	if d.end.writer {
		return fail(badfd)
	}
	if n == 0 {
		return ok(0)
	}
	msg, e := d.end.queue.Pop(int(n))
	if e != nil {
		buffered, _, _, writer := d.end.queue.PipeStatus()
		if buffered == 0 && !writer {
			return ok(0)
		}
		return fail(again)
	}
	d.end.peer.edge++
	return answer{value: uint64(len(msg.Bytes)), out: msg.Bytes}
}
func (d *descriptor) pipeWrite(b []byte) answer {
	if !d.end.writer {
		return fail(badfd)
	}
	if len(b) == 0 {
		return ok(0)
	}
	_, space, reader, _ := d.end.queue.PipeStatus()
	if !reader {
		return fail(32)
	}
	if space == 0 || len(b) <= pipeAtomic && len(b) > space {
		return fail(again)
	}
	b = b[:min(len(b), space)]
	if d.end.queue.Offer(b, nil) != nil {
		return fail(again)
	}
	d.end.peer.edge++
	return ok(uint64(len(b)))
}

// Poll a snapshot of the remote portion of a nonblocking pollfd vector.
// The adapter supplies no local descriptor and never trusts user revents.
func (a *authority) pollNow(ctx context.Context, q operation) answer {
	if q.pid != a.cfg.Worker {
		return fail(denied)
	}
	if q.limit == 0 || q.limit > 128*8 || q.limit%8 != 0 || uint32(len(q.in)) != q.limit {
		return fail(invalid)
	}
	out := make([]byte, len(q.in))
	var count uint64
	for i := 0; i < len(q.in); i += 8 {
		fd := le.Uint32(q.in[i:])
		mask := uint32(le.Uint16(q.in[i+4:]))
		if int32(fd) < 0 {
			continue
		}
		if fd < FirstFD || fd >= FirstFD+64 {
			return fail(denied)
		}
		ready := uint32(32)
		if d := a.fds[fd]; d != nil && (d.end == nil || d.end.owner == q.pid) {
			var err error
			ready, err = a.ready(ctx, d, mask)
			if err != nil {
				return ioerr(err)
			}
			if d.kind == file {
				ready = mask & 5
			}
			ready &= mask | 24
		}
		le.PutUint16(out[i+6:], uint16(ready))
		if ready != 0 {
			count++
		}
	}
	return answer{out: out, value: count}
}
