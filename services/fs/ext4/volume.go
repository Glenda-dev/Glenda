// Package ext4 provides local operations for the clean Alpine volume profile.
// The caller owns the exclusive device lease. VFS resolves links and checks
// credentials before requesting data. No path is resolved on the host.
package ext4

import (
	"context"
	"encoding/binary"
	"errors"
	"io"
	"io/fs"
	"os"
	"path"
	"strings"
	"sync"

	"github.com/diskfs/go-diskfs/backend/file"
	disk "github.com/diskfs/go-diskfs/filesystem/ext4"
)

var (
	ErrRecovery = errors.New("ext4: volume requires recovery")
	ErrReadOnly = errors.New("ext4: read-only volume")
	ErrUnknown  = errors.New("ext4: persistence unknown")
)

type Device interface {
	io.ReaderAt
	io.WriterAt
	Sync() error
}

// window never forwards a write outside the lease. Writes are enabled only
// during an in-place transfer, with the volume lock held.
type window struct {
	*io.SectionReader
	device             Device
	remaining, written int
	fault              error
}

func (*window) Close() error               { return nil }
func (*window) Stat() (fs.FileInfo, error) { return nil, errors.ErrUnsupported }
func (w *window) WriteAt(p []byte, off int64) (int, error) {
	if w.device == nil || w.remaining == 0 || len(p) > w.remaining || off < 0 || off > w.Size()-int64(len(p)) {
		w.fault = fs.ErrPermission
		return 0, w.fault
	}
	n, err := w.device.WriteAt(p, off)
	if n != len(p) && err == nil {
		err = io.ErrShortWrite
	}
	w.written += n
	w.remaining -= n
	w.fault = err
	return n, err
}

// Volume serializes the underlying library and never retains an open offset.
type Volume struct {
	mu      sync.Mutex
	disk    *disk.FileSystem
	storage *window
	uuid    [16]byte
}

func (v *Volume) UUID() [16]byte { return v.uuid }

func Mount(ctx context.Context, r io.ReaderAt, size int64) (*Volume, error) {
	return mount(ctx, r, nil, size)
}

func MountWritable(ctx context.Context, d Device, size int64) (*Volume, error) {
	return mount(ctx, d, d, size)
}

func mount(ctx context.Context, r io.ReaderAt, d Device, size int64) (*Volume, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if r == nil || size < 4096 || size%4096 != 0 {
		return nil, fs.ErrInvalid
	}
	w := &window{SectionReader: io.NewSectionReader(r, 0, size), device: d}
	var sb [1024]byte
	if _, err := w.ReadAt(sb[:], 1024); err != nil {
		return nil, err
	}
	if err := checkProfile(sb[:], size); err != nil {
		return nil, err
	}
	f, err := disk.Read(file.New(w, d == nil), size, 0, 512)
	if err != nil {
		return nil, err
	}
	return &Volume{disk: f, storage: w, uuid: [16]byte(sb[104:120])}, nil
}

func checkProfile(sb []byte, size int64) error {
	le := binary.LittleEndian
	if le.Uint16(sb[56:]) != 0xef53 {
		return fs.ErrInvalid
	}
	incompat := le.Uint32(sb[96:])
	if le.Uint16(sb[58:]) != 1 || incompat&4 != 0 || le.Uint32(sb[232:]) != 0 {
		return ErrRecovery
	}
	// Exact compat, incompat and ro_compat masks of the verified images.
	if le.Uint32(sb[92:]) != 0x3c || incompat != 0x2c2 || le.Uint32(sb[100:]) != 0x46b ||
		le.Uint32(sb[24:]) != 2 || le.Uint16(sb[88:]) != 256 || le.Uint16(sb[254:]) != 64 ||
		le.Uint32(sb[336:]) != 0 || int64(le.Uint32(sb[4:])) != size/4096 || le.Uint32(sb[224:]) != 8 {
		return errors.ErrUnsupported
	}
	return nil
}

// Node is local to a mount. The namespace is fixed for its lifetime.
type Node struct {
	volume *Volume
	name   string
	mode   fs.FileMode
	size   int64
	stat   disk.StatT
}

func (n Node) Inode() uint32           { return n.stat.Ino }
func (n Node) Mode() fs.FileMode       { return n.mode }
func (n Node) Size() int64             { return n.size }
func (n Node) Owner() (uint32, uint32) { return n.stat.UID, n.stat.GID }
func (n Node) Links() uint16           { return n.stat.Nlink }

func (v *Volume) Root(ctx context.Context) (Node, error) {
	v.mu.Lock()
	defer v.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return Node{}, err
	}
	info, err := v.disk.Stat("/")
	if err != nil {
		return Node{}, err
	}
	return v.node(".", info)
}

func (v *Volume) node(name string, info fs.FileInfo) (Node, error) {
	stat, ok := info.Sys().(*disk.StatT)
	if !ok || stat == nil {
		return Node{}, fs.ErrInvalid
	}
	return Node{v, name, info.Mode(), info.Size(), *stat}, nil
}

func (v *Volume) entries(ctx context.Context, dir Node) ([]fs.DirEntry, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if dir.volume != v || !dir.mode.IsDir() {
		return nil, fs.ErrInvalid
	}
	return v.disk.ReadDir(dir.name)
}

func (v *Volume) ReadDir(ctx context.Context, dir Node) ([]string, error) {
	v.mu.Lock()
	defer v.mu.Unlock()
	entries, err := v.entries(ctx, dir)
	if err != nil {
		return nil, err
	}
	names := make([]string, len(entries))
	for i, e := range entries {
		names[i] = e.Name()
	}
	return names, nil
}

// Lookup accepts one component and never follows the final symlink.
func (v *Volume) Lookup(ctx context.Context, dir Node, name string) (Node, error) {
	if name == "." || !fs.ValidPath(name) || len(name) > 255 || strings.ContainsAny(name, "/\x00") {
		return Node{}, fs.ErrInvalid
	}
	v.mu.Lock()
	defer v.mu.Unlock()
	entries, err := v.entries(ctx, dir)
	if err != nil {
		return Node{}, err
	}
	for _, e := range entries {
		if e.Name() == name {
			full := path.Join(dir.name, name)
			info, err := v.disk.Stat(full)
			if err != nil {
				return Node{}, err
			}
			return v.node(full, info)
		}
	}
	return Node{}, fs.ErrNotExist
}

func (v *Volume) ReadLink(ctx context.Context, n Node) (string, error) {
	v.mu.Lock()
	defer v.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return "", err
	}
	if n.volume != v || n.mode&fs.ModeSymlink == 0 {
		return "", fs.ErrInvalid
	}
	target, err := v.disk.ReadLink(n.name)
	if err == nil && int64(len(target)) != n.size {
		return "", errors.ErrUnsupported
	}
	return target, err
}

// Xattrs returns a fresh copy of the inode's extended attributes.
func (v *Volume) Xattrs(ctx context.Context, n Node) (map[string][]byte, error) {
	v.mu.Lock()
	defer v.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if n.volume != v {
		return nil, fs.ErrInvalid
	}
	name := n.name
	if name == "." {
		name = "/"
	}
	return v.disk.GetXattr(name)
}

// ReadPages follows io.ReaderAt short-read semantics.
func (v *Volume) ReadPages(ctx context.Context, n Node, p []byte, off int64) (int, error) {
	return v.transfer(ctx, n, p, off, false)
}

// WritePages overwrites existing dense file data without metadata changes.
// Allocation, timestamps and journal transactions are not supported.
func (v *Volume) WritePages(ctx context.Context, n Node, p []byte, off int64) (int, error) {
	return v.transfer(ctx, n, p, off, true)
}

func (v *Volume) transfer(ctx context.Context, n Node, p []byte, off int64, write bool) (int, error) {
	v.mu.Lock()
	defer v.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	if n.volume != v || !n.mode.IsRegular() || off < 0 {
		return 0, fs.ErrInvalid
	}
	flags := os.O_RDONLY
	w := v.storage
	if write {
		if w.device == nil {
			return 0, ErrReadOnly
		}
		f := n.stat.Flags
		if f.Immutable || f.AppendOnly || n.mode&(fs.ModeSetuid|fs.ModeSetgid) != 0 {
			return 0, fs.ErrPermission
		}
		if !f.Extents || f.JournalData || f.HugeFile || n.stat.Blocks != uint64((n.size+4095)/4096)*8 || off > n.size-int64(len(p)) {
			return 0, errors.ErrUnsupported
		}
		flags = os.O_RDWR
	}
	if len(p) == 0 {
		return 0, nil
	}
	if off >= n.size {
		return 0, io.EOF
	}
	h, err := v.disk.OpenFile(n.name, flags)
	if err != nil {
		return 0, err
	}
	defer h.Close()
	if _, err = h.Seek(off, io.SeekStart); err != nil {
		return 0, err
	}
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	if !write {
		count, err := io.ReadFull(h, p)
		if err == io.ErrUnexpectedEOF && int64(count) == n.size-off {
			return count, io.EOF
		}
		return count, err
	}
	w.remaining, w.written, w.fault = len(p), 0, nil
	defer func() { w.remaining = 0 }()
	count, err := h.Write(p)
	if w.fault != nil {
		return w.written, errors.Join(ErrUnknown, w.fault)
	}
	if err == nil && count != len(p) {
		err = io.ErrShortWrite
	}
	return w.written, err
}

// Commit waits for the device flush. It does not replay or create a journal.
func (v *Volume) Commit(ctx context.Context) error {
	v.mu.Lock()
	defer v.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return err
	}
	if v.storage.device == nil {
		return ErrReadOnly
	}
	if err := v.storage.device.Sync(); err != nil {
		return errors.Join(ErrUnknown, err)
	}
	return nil
}
