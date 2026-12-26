//go:build glenda

package platform

import (
	"net"
	"os"
	"runtime"
	"syscall"
	"time"
	"unsafe"
)

// TryWrite makes one send attempt. A zero prefix and nil error means
// no capacity is available yet. The caller retains the entire suffix.
func (c *conn) TryWrite(p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	if !c.wr.TryLock() {
		return 0, nil
	}
	defer c.wr.Unlock()
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.h == 0 {
		return 0, net.ErrClosed
	}
	if !c.write.IsZero() && !time.Now().Before(c.write) {
		return 0, os.ErrDeadlineExceeded
	}
	n, err := socket(5, c.h, uintptr(min(len(p), 65536)), uintptr(unsafe.Pointer(&p[0])))
	runtime.KeepAlive(p)
	if err == syscall.EAGAIN {
		return 0, nil
	}
	if err != nil {
		return 0, err
	}
	return int(n), nil
}

func (c *conn) Writable() bool {
	if !c.wr.TryLock() {
		return false
	}
	defer c.wr.Unlock()
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.h == 0 {
		return false
	}
	mask, err := socket(7, c.h, 4, 0)
	return err == nil && mask&4 != 0
}
