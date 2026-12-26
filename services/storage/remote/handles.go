package remote

import (
	"errors"
	"fmt"
	"io"
	"syscall"

	"glenda/services/fs/vfs"
	"glenda/services/management/control"
)

const (
	original = 70 + iota
	duplicate
	independent
	removed
	replacement
)

const deletedData = "Glenda-X"
const newData = "Glenda-new"

// EnableHandles selects a distinct ownership schema before Configure. The
// baseline volume and Linux persona tests retain their GEO1 contract.
func (x *Exercise) EnableHandles() { x.handles = true }

func (x *Exercise) fileSchema() string {
	if x.handles {
		return vfs.OpenSchema
	}
	return schema
}

func (x *Exercise) fileBytes() uint64 {
	if x.handles {
		return uint64(vfs.TransferBytes(4))
	}
	return recordBytes
}

func (x *Exercise) fileRecord(b []byte) bool {
	if x.handles {
		return uint64(len(b)) == x.fileBytes() && vfs.ValidTransfer(b)
	}
	return validRecord(b)
}

func put(m *vfs.Writable, fd uint32, b []byte) error {
	n, err := m.Write(fd, b)
	if err != nil {
		return err
	}
	if n != len(b) {
		return io.ErrShortWrite
	}
	return nil
}
func readAt(m *vfs.Writable, fd uint32, want string) error {
	b := make([]byte, len(want))
	n, err := m.ReadAt(fd, b, 0)
	if err != nil {
		return err
	}
	if n != len(b) || string(b) != want {
		return control.ErrInvalid
	}
	return nil
}

// A retains two independent descriptions of the renamed file. The first
// has a dup alias and an exclusive OFD lock. The third file is unlinked
// before sealing. Only its retained inode and the orphan chain survive.
func (x *Exercise) stageHandles(c *Client) ([]byte, uint64, error) {
	m, err := vfs.MountWritable(c)
	if err != nil {
		return nil, 0, err
	}
	for _, step := range []func() error{
		func() error { return m.Open(original, "handoff", false) },
		func() error { return m.Dup(original, duplicate) },
		func() error { return m.Open(independent, "handoff", false) },
		func() error { return m.Lock(original, 4, 20) },
		func() error { return put(m, duplicate, markerA) },
		func() error { return m.Rename("handoff", "renamed") },
		func() error { return m.Open(replacement, "handoff", true) },
		func() error { return put(m, replacement, []byte(newData)) },
		func() error { return m.Close(replacement) },
		func() error { return m.Open(removed, "deleted", true) },
		func() error { return put(m, removed, []byte(deletedData)) },
		func() error { return m.Unlink("deleted") },
	} {
		if err = step(); err != nil {
			return nil, 0, err
		}
	}
	old, off, err := m.Info(original)
	if err != nil {
		return nil, 0, err
	}
	gone, _, err := m.Info(removed)
	if err != nil {
		return nil, 0, err
	}
	if off != uint64(len(markerA)) || old.References != 2 || old.Unlinked || !gone.Unlinked || gone.Inode == old.Inode {
		return nil, 0, control.ErrInvalid
	}
	record, err := m.Seal()
	if err != nil {
		return nil, 0, err
	}
	if err = put(m, original, markerB); !errors.Is(err, syscall.ESTALE) {
		return nil, 0, control.ErrDenied
	}
	x.logf("GLENDA:HANDLES A frozen inode=%d orphan=%d pages=%d fds=4 descriptions=3", old.Inode, gone.Inode, m.ResidentPages())
	return record, old.Inode, nil
}

func (x *Exercise) finishHandles(c *Client, m *vfs.Writable) error {
	old, off, err := m.Info(original)
	if err != nil {
		return err
	}
	alias, cursor, err := m.Info(duplicate)
	if err != nil {
		return err
	}
	other, start, err := m.Info(independent)
	if err != nil {
		return err
	}
	gone, removedOff, err := m.Info(removed)
	if err != nil {
		return err
	}
	if old != alias || old != other || old.Unlinked || old.References != 2 || off != cursor || off != 8 || start != 0 ||
		gone.Inode == old.Inode || !gone.Unlinked || gone.References != 1 || removedOff != 8 {
		return control.ErrInvalid
	}

	// B has imported metadata only. The first data read must fault a block
	// from C, independently of any data A had resident.
	before := m.ResidentPages()
	if err = readAt(m, original, string(markerA)); err != nil {
		return err
	}
	fetched := m.ResidentPages() - before
	if fetched < 1 {
		return fmt.Errorf("original FD did not fault a data page")
	}
	if err = readAt(m, removed, deletedData); err != nil {
		return err
	}
	if err = m.Open(replacement, "deleted", false); !errors.Is(err, syscall.ENOENT) {
		return fmt.Errorf("deleted name: %v", err)
	}
	if err = m.Open(replacement, "handoff", false); err != nil {
		return err
	}
	fresh, _, err := m.Info(replacement)
	if err != nil {
		return err
	}
	if fresh.Inode == old.Inode || fresh.Inode == gone.Inode {
		return control.ErrInvalid
	}
	if err = readAt(m, replacement, newData); err != nil {
		return err
	}
	if err = m.Lock(independent, 8, 9); !errors.Is(err, syscall.EAGAIN) {
		return control.ErrDenied
	}
	if err = put(m, original, markerB); err != nil {
		return err
	}
	_, advanced, err := m.Info(duplicate)
	if err != nil {
		return err
	}
	if advanced != 16 {
		return control.ErrInvalid
	}
	if err = m.Close(original); err != nil {
		return err
	}
	if err = m.Lock(independent, 8, 9); !errors.Is(err, syscall.EAGAIN) {
		return control.ErrDenied
	}
	if err = m.Close(duplicate); err != nil {
		return err
	}
	if err = m.Lock(independent, 8, 9); err != nil {
		return err
	}
	if err = put(m, removed, markerB); err != nil {
		return err
	}
	if err = m.Sync(); err != nil {
		return err
	}
	if err = readAt(m, removed, deletedData+string(markerB)); err != nil {
		return err
	}
	for _, fd := range []uint32{removed, independent, replacement} {
		if err = m.Close(fd); err != nil {
			return err
		}
	}
	if err = m.Unmount(); err != nil {
		return err
	}
	m, err = vfs.MountWritable(c)
	if err != nil {
		return err
	}
	if err = m.Open(original, "renamed", false); err != nil {
		return err
	}
	current, _, err := m.Info(original)
	if err != nil {
		return err
	}
	if current.Inode != old.Inode || current.Generation != old.Generation {
		return control.ErrInvalid
	}
	if err = readAt(m, original, string(markerA)+string(markerB)); err != nil {
		return err
	}
	if err = m.Close(original); err != nil {
		return err
	}
	if err = m.Unmount(); err != nil {
		return err
	}
	x.logf("GLENDA:HANDLES B inode=%d new=%d orphan=%d cold=%d lock=conflict-retained-released alias=16 orphan-released=1", old.Inode, fresh.Inode, gone.Inode, fetched)
	x.logf("GLENDA:HANDOFF B A-disconnected ext4 read-write-sync-reopen inode=%d offset=%d", old.Inode, advanced)
	return nil
}
