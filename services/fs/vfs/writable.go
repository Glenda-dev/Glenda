//go:build !glendaguest

package vfs

import (
	"errors"
	"math"
	"strings"
	"syscall"
	"time"

	ext4 "glenda/services/fs/ext4/guest"
	"glenda/services/storage/blockcache"
	storage "glenda/services/storage/storage/guest"
)

// Writable is a single, externally serialized table of regular-file
// descriptions on an exclusive mount. The caller supplies authorized FD
// numbers and credentials. Names are components relative to the volume
// root. No path is retained or consulted when importing a description.
type Writable struct {
	disk    *ext4.Paged
	journal *storage.Journal
	window  *blockcache.Window
	files   map[uint32]*openFile
	sealed  bool
}

type openFile struct {
	inode, offset uint64
	start, end    uint64 // one exclusive, half-open OFD lock. End zero means unlocked.
	refs          int
}

func MountWritable(dev blockcache.Device) (*Writable, error) {
	return mountWritable(dev, [16]byte{}, nil)
}

func mountWritable(dev blockcache.Device, id [16]byte, keep []ext4.OpenInode) (*Writable, error) {
	w := blockcache.New(dev)
	if keep != nil {
		// Check the binding before recovery can publish a journal transaction.
		var super [4096]byte
		if n, err := dev.ReadAt(super[:], 0); err != nil {
			return nil, err
		} else if n != len(super) {
			return nil, syscall.EIO
		}
		if [16]byte(super[1128:1144]) != id {
			return nil, syscall.ESTALE
		}
	}
	j, err := storage.Recover(w)
	if err != nil {
		return nil, err
	}
	m, err := ext4.MountPaged(w, keep)
	if err != nil {
		return nil, err
	}
	if keep != nil {
		got, err := m.UUID()
		if err != nil {
			return nil, err
		}
		if got != id {
			return nil, syscall.ESTALE
		}
	}
	return &Writable{disk: m, journal: j, window: w, files: make(map[uint32]*openFile)}, nil
}

func (m *Writable) ResidentPages() int { return m.window.Resident() }

func (m *Writable) call(op, n, off uint64, b []byte) (uint64, error) {
	if m.sealed {
		return 0, syscall.ESTALE
	}
	p := [512]uint64{4: n, 5: off, 6: uint64(len(b)), 19: uint64(time.Now().Unix())}
	return m.disk.Call(op, &p, b)
}

func component(name string) bool {
	return name != "" && name != "." && name != ".." && len(name) <= 255 && !strings.ContainsAny(name, "/\x00")
}

func (m *Writable) free(fd uint32) error {
	if m.sealed {
		return syscall.ESTALE
	}
	if fd > math.MaxInt32 {
		return syscall.EBADF
	}
	if m.files[fd] != nil {
		return syscall.EBUSY
	}
	if len(m.files) >= maxFDs {
		return syscall.EMFILE
	}
	return nil
}

func (m *Writable) Open(fd uint32, name string, create bool) error {
	if err := m.free(fd); err != nil {
		return err
	}
	if !component(name) {
		return syscall.EINVAL
	}
	var n uint64
	var err error
	if create {
		n, err = m.call(7, 2, 0100600, []byte(name))
	} else {
		n, err = m.call(2, 2, 0, []byte(name))
	}
	if err != nil {
		return err
	}
	if _, err = m.call(19, n, 0, nil); err != nil {
		return err
	}
	if _, err = m.disk.Held(n); err != nil {
		_, release := m.call(20, n, 0, nil)
		return errors.Join(err, release)
	}
	m.files[fd] = &openFile{inode: n, refs: 1}
	return nil
}
func (m *Writable) Rename(old, next string) error {
	if m.sealed {
		return syscall.ESTALE
	}
	if !component(old) || !component(next) {
		return syscall.EINVAL
	}
	p := [512]uint64{4: 2, 5: 2, 6: uint64(len(old)), 7: uint64(len(next)), 19: uint64(time.Now().Unix())}
	_, err := m.disk.Call(11, &p, []byte(old+next))
	return err
}
func (m *Writable) Unlink(name string) error {
	if !component(name) {
		return syscall.EINVAL
	}
	_, err := m.call(9, 2, 0, []byte(name))
	return err
}

func (m *Writable) file(fd uint32) (*openFile, error) {
	if m.sealed {
		return nil, syscall.ESTALE
	}
	f := m.files[fd]
	if f == nil {
		return nil, syscall.EBADF
	}
	return f, nil
}
func (m *Writable) Dup(from, to uint32) error {
	f, err := m.file(from)
	if err != nil {
		return err
	}
	if err = m.free(to); err != nil {
		return err
	}
	m.files[to] = f
	f.refs++
	return nil
}
func (m *Writable) Close(fd uint32) error {
	f, err := m.file(fd)
	if err != nil {
		return err
	}
	if f.refs == 1 {
		if _, err = m.call(20, f.inode, 0, nil); err != nil {
			return err
		}
	}
	f.refs--
	delete(m.files, fd)
	return nil
}
func (m *Writable) Info(fd uint32) (ext4.OpenInode, uint64, error) {
	f, err := m.file(fd)
	if err != nil {
		return ext4.OpenInode{}, 0, err
	}
	held, err := m.disk.Held(f.inode)
	return held, f.offset, err
}
func (m *Writable) io(fd uint32, op uint64, p []byte, offset *uint64) (int, error) {
	f, err := m.file(fd)
	if err != nil {
		return 0, err
	}
	off := f.offset
	if offset != nil {
		off = *offset
	}
	if off > math.MaxInt64-uint64(len(p)) {
		return 0, syscall.EOVERFLOW
	}
	n, err := m.call(op, f.inode, off, p)
	if err != nil {
		return 0, err
	}
	if offset == nil {
		f.offset += n
	}
	return int(n), nil
}
func (m *Writable) ReadAt(fd uint32, b []byte, off uint64) (int, error) { return m.io(fd, 3, b, &off) }
func (m *Writable) Read(fd uint32, b []byte) (int, error)               { return m.io(fd, 3, b, nil) }
func (m *Writable) Write(fd uint32, b []byte) (int, error)              { return m.io(fd, 6, b, nil) }

// Lock replaces the description's range. A conflicting request leaves the
// previous range in effect. The last alias close drops the lock.
func (m *Writable) Lock(fd uint32, start, end uint64) error {
	f, err := m.file(fd)
	if err != nil {
		return err
	}
	if start >= end || end > math.MaxInt64 {
		return syscall.EINVAL
	}
	for _, other := range m.files {
		if other != f && other.inode == f.inode && other.end > start && end > other.start {
			return syscall.EAGAIN
		}
	}
	f.start, f.end = start, end
	return nil
}
func (m *Writable) Sync() error {
	if m.sealed {
		return syscall.ESTALE
	}
	return m.journal.Checkpoint(false)
}
func (m *Writable) Unmount() error {
	if m.sealed {
		return syscall.ESTALE
	}
	if len(m.files) != 0 {
		return syscall.EBUSY
	}
	if err := m.journal.Checkpoint(true); err != nil {
		return err
	}
	m.sealed = true
	return nil
}
