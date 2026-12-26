package remote

import (
	"github.com/diskfs/go-diskfs/backend"
	"github.com/diskfs/go-diskfs/filesystem/ext4"
	"io"
	"io/fs"
	"os"
)

type storage struct{ *Client }

// go-diskfs uses positional IO exclusively for ext4. No file descriptor,
// pathname or seek-based access is exposed at this boundary.
func (s storage) Sys() (*os.File, error)         { return nil, backend.ErrNotSuitable }
func (s storage) Stat() (fs.FileInfo, error)     { return nil, backend.ErrNotSuitable }
func (s storage) Read([]byte) (int, error)       { return 0, backend.ErrNotSuitable }
func (s storage) Seek(int64, int) (int64, error) { return 0, backend.ErrNotSuitable }
func (s storage) Path() string                   { return "" }
func (s storage) Close() error                   { return nil }
func (s storage) Writable() (backend.WritableFile, error) {
	if s.binding.Methods[len(s.binding.Methods)-1] < 3 {
		return nil, backend.ErrIncorrectOpenMode
	}
	return s, nil
}
func (c *Client) Mount() (*ext4.FileSystem, error) { return ext4.Read(storage{c}, c.size, 0, 512) }
func (c *Client) ReadInput() ([]byte, error) {
	fs, err := c.Mount()
	if err != nil {
		return nil, err
	}
	defer fs.Close()
	f, err := fs.OpenFile("/input", os.O_RDONLY)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	return io.ReadAll(io.LimitReader(f, 65536))
}
