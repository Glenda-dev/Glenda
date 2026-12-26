// Package blockcache backs one exclusive, bounded ext4 mount with a paged
// device. The owner serializes access. Pages are pinned until the mount is
// dropped. Only storage's JBD2 checkpoint may publish a dirty block.
package blockcache

import (
	"errors"
	"io"
	"unsafe"
)

const (
	Block       = 4096
	Blocks      = 57344
	Bytes       = Blocks * Block
	maxResident = 2048
	maxTransfer = 128 << 10
)

type Device interface {
	io.ReaderAt
	io.WriterAt
	Sync() error
}

type Window struct {
	dev   Device
	marks [Blocks / 8]byte
	pages [Blocks]*[Block]byte
	count int
	err   error
}

// New takes exclusive ownership of a device already scoped to Bytes. Never
// repoint a window at another generation, even if it has the same disk UUID.
func New(dev Device) *Window { return &Window{dev: dev} }

func (w *Window) Marks() unsafe.Pointer { return unsafe.Pointer(&w.marks[0]) }
func (w *Window) Resident() int         { return w.count }

// A metadata load can fail deep inside the existing synchronous leaf.
// Unwind only our own I/O abort. All other panics propagate normally.
// Subsequent calls must abandon this mount and recover a fresh one.
type abort struct{ window *Window }

func (w *Window) fail(err error) {
	w.err = err
	panic(abort{w})
}

func (w *Window) Run(f func() error) (err error) {
	if w.err != nil {
		return w.err
	}
	defer func() {
		if v := recover(); v != nil {
			if a, ok := v.(abort); !ok || a.window != w {
				panic(v)
			}
			err = w.err
		}
	}()
	return f()
}

func (w *Window) read(pos uint64, buf []byte) {
	n, err := w.dev.ReadAt(buf, int64(pos))
	if err != nil {
		w.fail(err)
	}
	if n != len(buf) {
		w.fail(io.ErrUnexpectedEOF)
	}
}

// At returns a pinned address only for the remainder of the containing
// block. The leaf splits bulk clears and copies at block boundaries.
func (w *Window) At(pos uint64) unsafe.Pointer {
	if pos >= Bytes {
		w.fail(errors.New("block address outside the data partition"))
	}
	index := pos / Block
	p := w.pages[index]
	if p == nil {
		if w.count >= maxResident {
			w.fail(errors.New("exclusive block window exhausted"))
		}
		p = new([Block]byte)
		w.read(index*Block, p[:])
		w.pages[index] = p
		w.count++
	}
	return unsafe.Pointer(&p[pos%Block])
}

// Transfer implements the existing storage gate's whole-block I/O and
// barriers. A reload (4) must overwrite even an already resident block.
// In particular, JBD2 publishes the recovery flag on the *old* superblock.
func (w *Window) Transfer(op, pos, size uint64) {
	if op == 6 && pos == 0 && size == 0 {
		if err := w.dev.Sync(); err != nil {
			w.fail(err)
		}
		return
	}
	if op != 4 && op != 5 || size == 0 || pos > Bytes || size > Bytes-pos || (pos|size)%Block != 0 {
		w.fail(errors.New("invalid checkpoint transfer"))
	}
	for size > 0 {
		n := min(size, maxTransfer)
		buf := make([]byte, n)
		if op == 4 {
			w.read(pos, buf)
		}
		for off := uint64(0); off < n; off += Block {
			page := w.pages[(pos+off)/Block]
			if page == nil {
				w.fail(errors.New("checkpoint refers to a nonresident page"))
			}
			if op == 4 {
				copy(page[:], buf[off:off+Block])
			} else {
				copy(buf[off:off+Block], page[:])
			}
		}
		if op == 5 {
			sent, err := w.dev.WriteAt(buf, int64(pos))
			if err != nil {
				w.fail(err)
			}
			if sent != len(buf) {
				w.fail(io.ErrShortWrite)
			}
		}
		pos += n
		size -= n
	}
}
