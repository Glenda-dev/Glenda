package nginx

import (
	"context"
	"encoding/binary"
	"github.com/diskfs/go-diskfs/filesystem/ext4"
	"io"
	"io/fs"
	"strings"
)

func filePath(p string) bool {
	return (p == "html" || strings.HasPrefix(p, "html/")) && fs.ValidPath(p) && !strings.ContainsRune(p, 0)
}
func (a *authority) open(path string) (*descriptor, error) {
	if !filePath(path) {
		return nil, fs.ErrPermission
	}
	info, err := fs.Stat(a.fs, path)
	if err != nil {
		// go-diskfs does not wrap fs.ErrNotExist for absent path components.
		if strings.Contains(err.Error(), "does not exist") || strings.Contains(err.Error(), "not found") {
			return nil, fs.ErrNotExist
		}
		return nil, err
	}
	meta, ok := info.Sys().(*ext4.StatT)
	if !ok || meta.Ino == 0 || meta.LinkTarget != "" || !info.Mode().IsRegular() && !info.IsDir() {
		return nil, fs.ErrPermission
	}
	d := &descriptor{kind: file, path: path, info: info, inode: uint64(meta.Ino)}
	if !info.IsDir() {
		d.handle, err = a.fs.Open(path)
		if err != nil {
			return nil, err
		}
	}
	return d, nil
}
func (d *descriptor) stat(machine, form uint64) answer {
	if d.kind != file || d.info == nil {
		return fail(badfd)
	}
	info := d.info
	meta := info.Sys().(*ext4.StatT)
	mode := uint64(info.Mode().Perm()) | 0100000
	if info.IsDir() {
		mode = uint64(info.Mode().Perm()) | 0040000
	}
	size := uint64(info.Size())
	mtime := uint64(info.ModTime().Unix())
	atime := uint64(meta.AccessTime.Unix())
	ctime := uint64(meta.ChangeTime.Unix())
	var b [32]uint64
	n := 128
	switch form {
	case 4:
		n = 256
		b[0] = 4096<<32 | 0x7ff
		b[2], b[3] = uint64(meta.Nlink)|uint64(meta.UID)<<32, uint64(meta.GID)|mode<<32
		b[4], b[5], b[6] = d.inode, size, meta.Blocks
		b[8], b[12], b[14] = atime, ctime, mtime
		b[17] = 1 << 32
	case 1, 3:
		b[0], b[1] = 1, d.inode
		if machine == 62 {
			n = 144
			b[2], b[3], b[4] = uint64(meta.Nlink), mode|uint64(meta.UID)<<32, uint64(meta.GID)
		} else {
			b[2], b[3] = mode|uint64(meta.Nlink)<<32, uint64(meta.UID)|uint64(meta.GID)<<32
		}
		b[6], b[7], b[8] = size, 4096, meta.Blocks
		b[9], b[11], b[13] = atime, mtime, ctime
	default:
		return fail(invalid)
	}
	out, _ := binary.Append(nil, le, b[:n/8])
	return answer{out: out}
}
func (d *descriptor) read(n uint32, offset int64) answer {
	if d.kind != file || d.handle == nil {
		return fail(21)
	}
	if offset < 0 {
		return fail(invalid)
	}
	s, ok := d.handle.(io.Seeker)
	if !ok {
		return fail(29)
	}
	if _, e := s.Seek(offset, io.SeekStart); e != nil {
		return ioerr(e)
	}
	b := make([]byte, n)
	nr, e := io.ReadFull(d.handle, b)
	return data(b, nr, e)
}
func (a *authority) files(ctx context.Context, q operation, d *descriptor) answer {
	v := q.arg
	if q.method == 3 || q.method == 23 && len(q.in) > 0 {
		if q.method == 3 && v[1]&(3|64|512) != 0 {
			return fail(30)
		}
		f, e := a.open(string(q.in))
		if e != nil {
			return ioerr(e)
		}
		if q.method == 3 {
			f.flags = uint32(v[1])
			r := a.install(f)
			if r.code == 0 {
				return r
			}
			if f.handle != nil {
				f.handle.Close()
			}
			return r
		}
		if f.handle != nil {
			defer f.handle.Close()
		}
		return f.stat(a.cfg.Machine, v[2])
	}
	if d == nil || v[0] >= FirstFD+64 || v[0] < FirstFD {
		return fail(badfd)
	}
	switch q.method {
	case 1, 9:
		if q.method == 1 {
			if d.kind == datagram {
				return a.readPacket(d, q.limit, 0)
			}
			if d.kind == pipe {
				return d.pipeRead(q.limit)
			}
			if d.kind == event {
				return d.eventRead(q.limit)
			}
			if d.kind == conn {
				return a.receive(ctx, d, q.limit)
			}
		}
		off := d.offset
		if q.method == 9 {
			off = int64(v[1])
		}
		r := d.read(q.limit, off)
		if q.method == 1 {
			d.offset += int64(r.value)
		}
		a.cfg.Log("GLENDA:NGINX F%d pid=%d tid=%d fd=%d object=%d inode=%d offset=%d bytes=%d errno=%d", q.method, q.pid, q.tid, v[0], d.object, d.inode, off, r.value, r.code)
		return r
	case 2, 11:
		if d.kind == datagram {
			return d.writePacket(q.in)
		}
		if d.kind == pipe {
			r := d.pipeWrite(q.in)
			if a.cfg.Log != nil {
				a.cfg.Log("GLENDA:WEB pipe write tid=%d peer=%d rpc=%d object=%d requested=%d accepted=%d errno=%d", q.tid, q.sender, q.op.Serial, d.object, len(q.in), r.value, r.code)
			}
			return r
		}
		if d.kind == event {
			return d.eventWrite(q.in)
		}
		return a.send(ctx, d, q.in)
	case 4:
		return a.close(ctx, uint32(v[0]), d)
	case 6:
		// Both file offsets and event counters belong to the description. An
		// exact target in the other FD domain requires coordinated replacement.
		if d.kind != datagram && d.kind != pipe && d.kind != event && (d.kind != file || d.handle == nil) {
			return fail(unsupported)
		}
		target, how, flags := v[1], v[2], v[3]
		if how > 2 || flags&^0x80000 != 0 || how != 2 && flags != 0 {
			return fail(invalid)
		}
		if how == 0 {
			target = max(target, FirstFD)
			for target < FirstFD+64 && a.fds[uint32(target)] != nil {
				target++
			}
			if target >= FirstFD+64 {
				return fail(24)
			}
		} else {
			if target < FirstFD || target >= FirstFD+64 {
				return fail(badfd)
			}
			if target == v[0] {
				if how == 2 {
					return fail(invalid)
				}
				return ok(target)
			}
			if dest := a.fds[uint32(target)]; dest != nil {
				if dest.kind != file {
					return fail(unsupported)
				}
				if result := a.close(ctx, uint32(target), dest); result.code != 0 {
					return result
				}
			}
		}
		a.fds[uint32(target)] = d
		a.cloexec[target-FirstFD] = flags != 0
		return ok(target)
	case 8:
		if d.kind != file {
			return fail(29)
		}
		off := int64(v[1])
		switch v[2] {
		case 0:
		case 1:
			off += d.offset
		case 2:
			off += d.info.Size()
		default:
			return fail(invalid)
		}
		if off < 0 {
			return fail(invalid)
		}
		d.offset = off
		return ok(uint64(off))
	case 12:
		dst := a.fds[uint32(v[1])]
		if dst == nil || dst.kind != conn {
			return fail(badfd)
		}
		off := d.offset
		if v[3] != 0 {
			off = int64(v[2])
		}
		r := a.transfer(ctx, d, dst, off, min(bound(v[4]), 32<<10))
		if v[3] == 0 {
			d.offset += int64(r.value)
		}
		a.cfg.Log("GLENDA:NGINX F12 pid=%d tid=%d fd=%d object=%d inode=%d offset=%d bytes=%d tcp=%d errno=%d", q.pid, q.tid, v[0], d.object, d.inode, off, r.value, dst.id, r.code)
		return r
	case 14:
		switch v[1] {
		case 1:
			if a.cloexec[v[0]-FirstFD] {
				return ok(1)
			}
			return ok(0)
		case 2:
			a.cloexec[v[0]-FirstFD] = v[2]&1 != 0
			return ok(0)
		case 3:
			return ok(uint64(d.flags &^ 0x80000))
		case 4:
			if d.end != nil && v[2]&nonblock == 0 {
				return fail(unsupported)
			}
			d.flags = d.flags&^0x800 | uint32(v[2])&0x800
			return ok(0)
		}
	case 15:
		if v[1] == 0x5421 {
			if d.end != nil && v[2] == 0 {
				return fail(unsupported)
			}
			d.flags &^= 0x800
			if v[2] != 0 {
				d.flags |= 0x800
			}
			return ok(0)
		}
	case 23:
		return d.stat(a.cfg.Machine, v[2])
	}
	return fail(unsupported)
}

// F12 pins both descriptions throughout one provider operation. For the
// read-only volume, a short TCP completion retains the unsent suffix for
// the next transfer on the same objects at the same position.
func (a *authority) transfer(ctx context.Context, d, dst *descriptor, off int64, n uint32) answer {
	if d.kind != file || d.handle == nil || off < 0 {
		return fail(invalid)
	}
	if n == 0 {
		return ok(0)
	}
	if dst.limited() {
		return fail(again)
	}
	if dst.capped {
		n = min(n, uint32(initialCredit-dst.sent))
	}
	if len(d.tail) == 0 || d.tailSocket != dst.object || d.tailAt != off {
		chunk := d.read(n, off)
		if chunk.code != 0 || chunk.value == 0 {
			return chunk
		}
		if a.traceCopies {
			a.cfg.Log("GLENDA:COPY file-to-buffer method=12 object=%d offset=%d bytes=%d", d.object, off, len(chunk.out))
		}
		d.tail, d.tailSocket, d.tailAt = chunk.out, dst.object, off
	}
	r := a.send(ctx, dst, d.tail[:min(len(d.tail), int(n))])
	if r.value > 0 {
		d.tail = d.tail[r.value:]
		d.tailAt += int64(r.value)
		if len(d.tail) == 0 {
			d.tail = nil
		}
	}
	return r
}
