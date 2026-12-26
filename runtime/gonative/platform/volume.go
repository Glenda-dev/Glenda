//go:build glenda

package platform

import (
	"io"
	"runtime"
	"sync"
	"syscall"
	"unsafe"
)

// Volume refers to this boot's single approved virtio-blk device.
type Volume struct{ mu sync.Mutex }

const diskBytes = 256 << 20
const sector = 512

func sectors(write bool, p []byte, off int64) error {
	op := uintptr(0x204)
	if write {
		op++
	}
	n, e := runtime.GlendaCall(op, uintptr(off), uintptr(unsafe.Pointer(&p[0])), uintptr(len(p)), 0)
	runtime.KeepAlive(p)
	if e != 0 {
		return syscall.Errno(e)
	}
	if int(n) != len(p) {
		return io.ErrUnexpectedEOF
	}
	return nil
}

func (v *Volume) transfer(p []byte, off int64, write bool) (int, error) {
	if off < 0 || off > diskBytes {
		return 0, syscall.EINVAL
	}
	v.mu.Lock()
	defer v.mu.Unlock()
	done := 0
	for len(p) > 0 {
		if off == diskBytes {
			if write {
				return done, io.ErrShortWrite
			}
			return done, io.EOF
		}
		n := min(len(p), 1<<20, diskBytes-int(off))
		if sub := int(off) % sector; sub != 0 || n < sector {
			var buf [sector]byte
			start := off - int64(sub)
			if err := sectors(false, buf[:], start); err != nil {
				return done, err
			}
			n = min(n, sector-sub)
			if write {
				copy(buf[sub:], p[:n])
				if err := sectors(true, buf[:], start); err != nil {
					return done, err
				}
			} else {
				copy(p[:n], buf[sub:])
			}
		} else {
			n = n / sector * sector
			if err := sectors(write, p[:n], off); err != nil {
				return done, err
			}
		}
		done += n
		off += int64(n)
		p = p[n:]
	}
	return done, nil
}
func (v *Volume) ReadAt(p []byte, off int64) (int, error)  { return v.transfer(p, off, false) }
func (v *Volume) WriteAt(p []byte, off int64) (int, error) { return v.transfer(p, off, true) }
func (v *Volume) Sync() error {
	v.mu.Lock()
	defer v.mu.Unlock()
	_, err := invoke(0x206, 0, 0, 0, 0)
	return err
}
