package vfs

import (
	"context"
	"io"
	"io/fs"
	"sync"
	"sync/atomic"
)

const pageSize = 4096

// A direct-mapped cache bounds memory per volume. A slot serializes
// competing fills without taking any namespace or description lock.
type slot struct {
	mu    sync.Mutex
	valid bool
	ino   uint32
	index int64
	data  [pageSize]byte
}

func (e *entry) readAt(ctx context.Context, p []byte, off int64) (int, error) {
	if off < 0 {
		return 0, fs.ErrInvalid
	}
	size := e.node.Size()
	done := 0
	for len(p) > 0 {
		if err := ctx.Err(); err != nil {
			return done, err
		}
		if off >= size {
			return done, io.EOF
		}
		pages := &e.mount.volume.pages
		index := off / pageSize
		ino := e.node.Inode()
		s := &pages[(int64(ino)+index)%int64(len(pages))]
		n, err := s.copyPage(ctx, e.node, p, off)
		done += n
		off += int64(n)
		p = p[n:]
		if err != nil {
			return done, err
		}
	}
	return done, nil
}

func (s *slot) copyPage(ctx context.Context, node Node, p []byte, off int64) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	index := off / pageSize
	start := index * pageSize
	limit := min(pageSize, node.Size()-start)
	if !s.valid || s.ino != node.Inode() || s.index != index {
		s.valid = false
		n, err := node.ReadPages(ctx, s.data[:limit], start)
		if n < 0 || int64(n) > limit {
			return 0, fs.ErrInvalid
		}
		if int64(n) != limit || err != nil && err != io.EOF {
			if err == nil || err == io.EOF {
				err = io.ErrUnexpectedEOF
			}
			if int64(n) <= off-start {
				return 0, err
			}
			return copy(p, s.data[off-start:n]), err
		}
		s.valid, s.ino, s.index = true, node.Inode(), index
	}
	return copy(p, s.data[off-start:limit]), nil
}

type description struct {
	entry  *entry
	access Access
	mu     sync.Mutex
	offset int64
}

// File is one closeable reference. Acquire shares the description and
// offset. A successful load pins an operation even if Close races it.
type File struct{ ref atomic.Pointer[description] }

func reference(d *description) *File {
	f := new(File)
	f.ref.Store(d)
	return f
}

func (v *View) Open(ctx context.Context, c Credentials, base *Directory, path string, access Access, opt Resolve) (*File, error) {
	if access == 0 || access & ^(Read|Execute|Write) != 0 {
		return nil, fs.ErrInvalid
	}
	e, err := v.resolve(ctx, c, base, path, opt)
	if err != nil {
		return nil, err
	}
	if e.node.Mode()&fs.ModeSymlink != 0 {
		return nil, ErrLoop
	}
	if !e.node.Mode().IsRegular() || e.node.Size() < 0 {
		return nil, fs.ErrInvalid
	}
	if access&Write != 0 {
		return nil, ErrReadOnly
	}
	if access&Execute != 0 && e.mount.noExec || !c.allows(e.node, access) {
		return nil, fs.ErrPermission
	}
	return reference(&description{entry: e, access: access}), nil
}

func (f *File) Acquire() (*File, error) {
	d := f.ref.Load()
	if d == nil {
		return nil, fs.ErrClosed
	}
	return reference(d), nil
}

func (f *File) Close() error {
	if f.ref.Swap(nil) == nil {
		return fs.ErrClosed
	}
	return nil
}

func (f *File) Stat() (Info, error) {
	d := f.ref.Load()
	if d == nil {
		return Info{}, fs.ErrClosed
	}
	return d.entry.info(), nil
}

func (f *File) ReadAt(ctx context.Context, p []byte, off int64) (int, error) {
	d := f.ref.Load()
	if d == nil {
		return 0, fs.ErrClosed
	}
	if d.access&Read == 0 {
		return 0, fs.ErrPermission
	}
	return d.entry.readAt(ctx, p, off)
}

func (f *File) Read(ctx context.Context, p []byte) (int, error) {
	d := f.ref.Load()
	if d == nil {
		return 0, fs.ErrClosed
	}
	if d.access&Read == 0 {
		return 0, fs.ErrPermission
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	n, err := d.entry.readAt(ctx, p, d.offset)
	d.offset += int64(n)
	return n, err
}

func (f *File) Seek(offset int64, whence int) (int64, error) {
	d := f.ref.Load()
	if d == nil {
		return 0, fs.ErrClosed
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	switch whence {
	case io.SeekStart:
	case io.SeekCurrent:
		offset += d.offset
	case io.SeekEnd:
		offset += d.entry.node.Size()
	default:
		return 0, fs.ErrInvalid
	}
	if offset < 0 {
		return 0, fs.ErrInvalid
	}
	d.offset = offset
	return offset, nil
}
