//go:build ignore

// Explicit host ABI test. Run with
// go test -race network.go trywrite.go trywrite_host_test.go
package platform

import (
	"net"
	"os"
	"syscall"
	"testing"
	"time"
)

var calls int
var sendResult uintptr
var sendError error
var writeMask uintptr

func invoke(op, h, arg, ptr, reserved uintptr) (uintptr, error) {
	if h != 42 || reserved != 0 {
		panic("invalid handle")
	}
	calls++
	switch op {
	case 0x105:
		if arg == 0 || arg > 65536 || ptr == 0 {
			panic("invalid span")
		}
		return sendResult, sendError
	case 0x107:
		if arg != 4 || ptr != 0 {
			panic("invalid poll")
		}
		return writeMask, nil
	}
	panic("invalid opcode")
}
func TestTryWrite(t *testing.T) {
	c := &conn{h: 42}
	buf := make([]byte, 1<<17)
	calls = 0
	c.wr.Lock()
	if c.Writable() {
		t.Fatal("parallel writer")
	}
	if n, e := c.TryWrite(buf); n != 0 || e != nil || calls != 0 {
		t.Fatal(n, e, calls)
	}
	c.wr.Unlock()
	writeMask = 16
	sendError = syscall.EAGAIN
	if c.Writable() {
		t.Fatal("hangup writable")
	}
	if n, e := c.TryWrite(buf); n != 0 || e != nil || calls != 2 {
		t.Fatal(n, e, calls)
	}
	writeMask = 4
	sendError = nil
	sendResult = 11
	if !c.Writable() {
		t.Fatal("capacity lost")
	}
	if n, e := c.TryWrite(buf); n != 11 || e != nil || calls != 4 {
		t.Fatal(n, e, calls)
	}
	c.SetWriteDeadline(time.Now().Add(-time.Second))
	if _, e := c.TryWrite(buf); e != os.ErrDeadlineExceeded || calls != 4 {
		t.Fatal(e)
	}
	c.h = 0
	if _, e := c.TryWrite(buf); e != net.ErrClosed || c.Writable() || calls != 4 {
		t.Fatal(e)
	}
}
