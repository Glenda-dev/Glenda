//go:build linux && !glenda

package stream

import (
	"bytes"
	"context"
	"io"
	"net"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

// Exercise a real bounded kernel send queue. This adapter is test-only.
type pressureTCP struct{ *net.TCPConn }

func (c pressureTCP) TryWrite(b []byte) (n int, err error) {
	r, e := c.SyscallConn()
	if e != nil {
		return 0, e
	}
	if e = r.Control(func(fd uintptr) { n, err = unix.Write(int(fd), b) }); e != nil {
		return 0, e
	}
	if err == unix.EAGAIN {
		return 0, nil
	}
	return n, err
}
func (c pressureTCP) Writable() bool {
	r, e := c.SyscallConn()
	if e != nil {
		return false
	}
	writable := false
	e = r.Control(func(fd uintptr) {
		p := []unix.PollFd{{Fd: int32(fd), Events: unix.POLLOUT}}
		_, err := unix.Poll(p, 0)
		writable = err == nil && p[0].Revents&unix.POLLOUT != 0
	})
	return e == nil && writable
}
func TestTryWritePressure(t *testing.T) {
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	peer, err := net.DialTimeout("tcp4", listener.Addr().String(), time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	raw, err := listener.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer raw.Close()
	c := pressureTCP{raw.(*net.TCPConn)}
	if err = c.SetWriteBuffer(4096); err != nil {
		t.Fatal(err)
	}
	s := &socket{raw: c}
	data := bytes.Repeat([]byte("ab01"), 32768)
	var sent []byte
	if s.poll(Writable) == 0 {
		t.Fatal("initial send blocked")
	}
	for len(sent) < 16<<20 {
		n, status := s.write(data, true)
		if status == again && s.poll(Writable) == 0 {
			break
		}
		if status != 0 && status != again {
			t.Fatal(status)
		}
		sent = append(sent, data[:n]...)
	}
	if len(sent) == 0 || len(sent) >= 16<<20 {
		t.Fatal("no backpressure")
	}
	deadline := time.Now().Add(4 * time.Second)
	peer.SetReadDeadline(deadline)
	received := make([]byte, len(sent))
	if _, e := io.ReadFull(peer, received); e != nil || !bytes.Equal(received, sent) {
		t.Fatal("prefix mismatch", e)
	}
	for s.poll(Writable) == 0 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if n, st := s.write([]byte("next"), true); st != 0 || n != 4 {
		t.Fatal(n, st)
	}
	if _, e := io.ReadFull(peer, received[:4]); e != nil || string(received[:4]) != "next" {
		t.Fatal("duplicate", e)
	}
}

type pressureListener struct{ net.Listener }

func (l pressureListener) Accept() (net.Conn, error) {
	raw, e := l.Listener.Accept()
	if e != nil {
		return nil, e
	}
	c := pressureTCP{raw.(*net.TCPConn)}
	if err := c.SetWriteBuffer(4096); err != nil {
		c.Close()
		return nil, err
	}
	return c, nil
}
func TestTrySendPortal(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 25*time.Second)
	defer cancel()
	listener, e := net.Listen("tcp4", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	endpoints, _ := testNodes(t, ctx, pressureListener{listener}, true)
	if _, e := endpoints[1].Bind(ctx); e == nil {
		t.Fatal("unexpected A binding")
	}
	client, e := endpoints[2].Bind(ctx)
	if e != nil {
		t.Fatal(e)
	}
	peer, e := net.DialTimeout("tcp4", listener.Addr().String(), time.Second)
	if e != nil {
		t.Fatal(e)
	}
	defer peer.Close()
	id, e := client.Accept(ctx, 0)
	if e != nil {
		t.Fatal(e)
	}
	data := bytes.Repeat([]byte("ab01"), 32768)
	var sent []byte
	for len(sent) < 16<<20 {
		n, err := client.TrySend(ctx, id, data)
		if err == ErrAgain {
			mask, err := client.Poll(ctx, id, Writable)
			if err != nil {
				t.Fatal(err)
			}
			if mask == 0 {
				break
			}
			continue
		}
		if err != nil || n <= 0 {
			t.Fatal(n, err)
		}
		sent = append(sent, data[:n]...)
	}
	if len(sent) == 0 || len(sent) >= 16<<20 {
		t.Fatal("no pressure")
	}
	peer.SetReadDeadline(time.Now().Add(5 * time.Second))
	got := make([]byte, len(sent))
	if _, e = io.ReadFull(peer, got); e != nil || !bytes.Equal(got, sent) {
		t.Fatal("prefix", e)
	}
	for {
		mask, e := client.Poll(ctx, id, Writable)
		if e != nil {
			t.Fatal(e)
		}
		if mask == Writable {
			break
		}
		time.Sleep(time.Millisecond)
	}
	if n, e := client.TrySend(ctx, id, []byte("next")); n != 4 || e != nil {
		t.Fatal(n, e)
	}
	if _, e = io.ReadFull(peer, got[:4]); e != nil || string(got[:4]) != "next" {
		t.Fatal("duplicate", e)
	}
	if e = client.Close(ctx, id); e != nil {
		t.Fatal(e)
	}
}
