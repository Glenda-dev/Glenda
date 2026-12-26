//go:build !glendaguest

package guestterminal_test

import (
	"encoding/binary"
	"runtime"
	"strings"
	"testing"
	"unsafe"

	console "glenda/services/io/console/guest"
	tty "glenda/services/unix/unix-terminal/guest"
)

type uart struct {
	page, transport [512]uint64
	tx, rx          int
	short           uint64
	loan            [8192]byte
	in              string
	out             strings.Builder
	clock           uint64
}

func newUART(t *testing.T) *uart {
	tty.Reset()
	u := &uart{}
	var pin runtime.Pinner
	pin.Pin(u)
	t.Cleanup(func() { tty.HostGate = nil; console.HostGate = nil; pin.Unpin() })
	u.page[0] = 9
	u.page[2] = uint64(uintptr(unsafe.Pointer(&u.loan)))
	u.page[3] = uint64(len(u.loan))
	u.page[21], u.page[22], u.page[24], u.page[25] = 1, 1, 1, 1
	u.transport = u.page
	u.transport[4] = 1
	if console.Entry(1, uint64(uintptr(unsafe.Pointer(&u.transport)))) != 0 {
		t.Fatal("console open")
	}
	tty.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if g == 9 && h == 0 && op == 7 {
			return u.clock
		}
		if g != 9 || h != 7 || op < 2 || op > 4 {
			t.Fatalf("bad terminal gate %d:%d", h, op)
		}
		u.transport[4], u.transport[5], u.transport[6], u.transport[7] = a, b, c, d
		return console.Entry(op, uint64(uintptr(unsafe.Pointer(&u.transport))))
	}
	console.HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if g != 9 || h != 0 || d != 0 {
			t.Fatal("bad console gate")
		}
		switch op {
		case 8:
			u.rx++
			if a == 0 || a > 7 || b != 0 || c != 0 {
				t.Fatal("bad packed read")
			}
			if len(u.in) == 0 {
				return ^uint64(10)
			}
			if a > uint64(len(u.in)) {
				a = uint64(len(u.in))
			}
			r := a << 56
			for i := uint64(0); i < a; i++ {
				r |= uint64(u.in[i]) << (8 * i)
			}
			u.in = u.in[a:]
			return r
		case 9:
			u.tx++
			if u.short != 0 && b > u.short {
				b = u.short
			}
			if c == 1 {
				for i := uint64(0); i < b; i++ {
					u.out.WriteByte(byte(a >> (8 * i)))
				}
			} else if c == 0 {
				u.out.Write(u.loan[a : a+b])
			} else {
				t.Fatal("bad transport mode")
			}
			return b
		}
		t.Fatal("unexpected operation", op)
		return 0
	}
	return u
}
func (u *uart) call(op, a, b uint64) int64 {
	u.page[4], u.page[5] = a, b
	return int64(tty.Entry(op, uint64(uintptr(unsafe.Pointer(&u.page)))))
}
func (u *uart) check(t *testing.T, op, a, b uint64, want int64) {
	t.Helper()
	if got := u.call(op, a, b); got != want {
		t.Fatalf("op %d args %x %x got %d want %d", op, a, b, got, want)
	}
}

func TestCanonical(t *testing.T) {
	u := newUART(t)
	u.in = "hix\x7f"
	u.check(t, 1, 16, 0, -11)
	u.check(t, 4, 5, 0, 4)
	u.in = "!\r\x04"
	u.check(t, 4, 5, 0, 5)
	u.check(t, 3, 0x541b, 4, 0)
	if u.loan[0] != 4 {
		t.Fatal("FIONREAD")
	}
	u.check(t, 1, 2, 0, 2)
	if string(u.loan[:2]) != "hi" {
		t.Fatal("short read")
	}
	u.check(t, 1, 16, 0, 2)
	if string(u.loan[:2]) != "!\n" {
		t.Fatal("ICRNL")
	}
	u.check(t, 1, 16, 0, 0)
	u.check(t, 1, 16, 1, -11)
	if s := u.out.String(); s != "hix\b \b!\r\n" {
		t.Fatalf("echo %q", s)
	}
	u.in = "bad\x15abc xyz\x17def\x04"
	u.check(t, 1, 20, 0, 7)
	if string(u.loan[:7]) != "abc def" {
		t.Fatal("erase word")
	}
	u.in = strings.Repeat("a", 4200) + "\n"
	u.check(t, 1, 8192, 0, -11)
	u.check(t, 1, 8192, 0, 4096)
	if u.loan[4095] != '\n' {
		t.Fatal("lost delimiter")
	}
}

func TestSignalsAndSessions(t *testing.T) {
	u := newUART(t)
	u.check(t, 3, 0x540f, 4, 0)
	if u.loan[0] != 1 {
		t.Fatal("foreground")
	}
	binary.LittleEndian.PutUint32(u.loan[:], 42)
	u.check(t, 3, 0x5410, 4, 0)
	u.check(t, 1, 1, 0, -11)
	u.check(t, 5, 0, 0, 1<<32|21)
	u.page[24] = 42
	u.in = "discard\x03"
	u.check(t, 1, 16, 0, -11)
	u.check(t, 5, 0, 0, 42<<32|2)
	u.check(t, 5, 0, 0, 0)
	u.in = "\x1a\x1c"
	u.check(t, 5, 0, 0, 42<<32|20)
	u.check(t, 5, 0, 0, 42<<32|3)
	u.check(t, 3, 0x5413, 8, 0)
	if u.loan[0] != 24 || u.loan[2] != 80 {
		t.Fatal("winsize")
	}
	u.loan[0] = 50
	u.check(t, 3, 0x5414, 8, 0)
	u.check(t, 5, 0, 0, 42<<32|28)
	u.check(t, 3, 0x5422, 0, 0)
	u.check(t, 3, 0x540f, 4, -25)
	u.page[22], u.page[25] = 3, 4
	u.check(t, 3, 0x540e, 0, -1)
	u.page[22], u.page[24] = 4, 4
	u.check(t, 3, 0x540e, 0, 0)
	u.check(t, 3, 0x5429, 4, 0)
	if u.loan[0] != 4 {
		t.Fatal("session")
	}
}

func TestRawTimeout(t *testing.T) {
	u := newUART(t)
	u.check(t, 3, 0x5401, 36, 0)
	if u.loan[17] != 3 || u.loan[27] != 26 {
		t.Fatal("defaults")
	}
	clear(u.loan[:16])
	u.loan[22], u.loan[23] = 1, 4
	u.check(t, 3, 0x5402, 36, 0)
	u.in = "\r\x03"
	u.check(t, 1, 16, 0, -11)
	u.clock = 90000000
	u.in = "x"
	u.check(t, 1, 16, 0, -11)
	u.clock = 120000000
	u.check(t, 1, 16, 0, -11)
	u.clock = 190000000
	u.check(t, 1, 16, 0, 3)
	if string(u.loan[:3]) != "\r\x03x" || u.out.Len() != 0 {
		t.Fatal("raw input")
	}
	u.check(t, 2, 3, 0, 3)
	if u.out.String() != "\r\x03x" {
		t.Fatal("raw output")
	}
	u.check(t, 3, 0x5401, 36, 0)
	u.loan[23] = 0
	u.check(t, 3, 0x5403, 36, 0)
	u.check(t, 1, 16, 1, -11)
	u.check(t, 1, 16, 0, -11)
	u.clock += 100000000
	u.check(t, 1, 16, 0, 0)
}

func TestOutputAndErrors(t *testing.T) {
	u := newUART(t)
	copy(u.loan[:], "ok\n")
	u.check(t, 2, 3, 0, 3)
	if u.out.String() != "ok\r\n" {
		t.Fatal("output")
	}
	u.check(t, 1, 8193, 0, -14)
	u.check(t, 3, 0x5401, 35, -14)
	u.check(t, 3, 0x5412, 1, -25)
	u.check(t, 3, 0x540a, 0, 0)
	u.check(t, 2, 3, 0, -11)
	u.check(t, 3, 0x540a, 1, 0)
	u.check(t, 2, 3, 0, 3)
	u.in = "drop\n"
	u.check(t, 3, 0x540b, 0, 0)
	u.check(t, 4, 5, 0, 4)
	if testing.AllocsPerRun(100, func() { tty.Call(4, &u.page, u.loan[:]) }) != 0 {
		t.Fatal("poll allocated")
	}
}

func TestBatchedUART(t *testing.T) {
	u := newUART(t)
	payload := strings.Repeat("x", 8192)
	copy(u.loan[:], payload)
	u.check(t, 2, 8192, 0, 8192)
	if u.tx != 2 || u.out.String() != payload {
		t.Fatal("bulk output", u.tx)
	}
	u.short = 2
	u.check(t, 2, 10, 0, 2)
	u.short = 0
	u.tx = 0
	u.in = "one\ntwo\n"
	u.check(t, 1, 8, 0, 4)
	if string(u.loan[:4]) != "one\n" || u.rx != 1 {
		t.Fatal("first line", u.rx)
	}
	u.check(t, 1, 8, 0, 4)
	if string(u.loan[:4]) != "two\n" || u.rx != 2 || u.tx != 2 {
		t.Fatal("read-ahead lost", u.rx)
	}
	u.transport[4], u.transport[5] = 1, 0
	if console.Entry(5, uint64(uintptr(unsafe.Pointer(&u.transport)))) != 0 {
		t.Fatal("hangup")
	}
	u.check(t, 2, 1, 0, -5)
	u.check(t, 4, 5, 0, 0x18)
	u.check(t, 1, 1, 0, 0)
}

func TestTermios2(t *testing.T) {
	const get, set, drain, flush = 0x802c542a, 0x402c542b, 0x402c542c, 0x402c542d
	u := newUART(t)
	read := func(ispeed, ospeed uint32) {
		t.Helper()
		clear(u.loan[:44])
		u.loan[44] = 0xa5
		u.check(t, 3, get, 44, 0)
		if binary.LittleEndian.Uint32(u.loan[36:]) != ispeed || binary.LittleEndian.Uint32(u.loan[40:]) != ospeed || u.loan[44] != 0xa5 {
			t.Fatalf("speeds %v want %d/%d", u.loan[36:45], ispeed, ospeed)
		}
	}
	read(38400, 38400)
	if u.loan[12]&8 == 0 || u.loan[17] != 3 || u.loan[27] != 26 {
		t.Fatal("unexpected default flags or control bytes")
	}
	for _, req := range []uint64{get, set, drain, flush} {
		u.check(t, 3, req, 43, -14)
	}
	u.loan[12] &^= 8
	binary.LittleEndian.PutUint32(u.loan[8:], 0x100010b0)
	binary.LittleEndian.PutUint32(u.loan[36:], 12345)
	binary.LittleEndian.PutUint32(u.loan[40:], 65432)
	u.check(t, 3, set, 44, 0)
	read(12345, 65432)
	clear(u.loan[:36])
	u.loan[36] = 0xff
	u.check(t, 3, 0x5401, 36, 0)
	if u.loan[12]&8 != 0 || u.loan[36] != 0xff {
		t.Fatal("legacy TCGETS changed width or lost ECHO setting")
	}
	u.check(t, 3, 0x5402, 36, 0)
	read(12345, 65432)
	binary.LittleEndian.PutUint32(u.loan[8:], 0x10b2)
	u.check(t, 3, drain, 44, 0)
	read(115200, 115200)
	binary.LittleEndian.PutUint32(u.loan[8:], 0x000d10bf)
	u.in = "stale\r"
	u.loan[16] = 1
	u.check(t, 3, flush, 44, -22)
	if u.in == "" {
		t.Fatal("invalid line discipline flushed pending input")
	}
	u.loan[16] = 0
	u.check(t, 3, flush, 44, 0)
	if u.in != "" {
		t.Fatal("TCSETSF2 left pending input")
	}
	read(9600, 4000000)
	binary.LittleEndian.PutUint32(u.loan[8:], 0xb0)
	u.check(t, 3, 0x5403, 36, 0)
	read(0, 0)
}

func TestTermios2PTY(t *testing.T) {
	u := newUART(t)
	u.check(t, 6, 0, 0, 0)
	clear(u.loan[:4])
	u.pty(t, 12, 0, 0, 0x40045431, 4, 0)
	u.check(t, 8, 0, 0, 0)
	u.pty(t, 12, 0, 1, 0x802c542a, 44, 0)
	u.loan[12] &^= 8
	binary.LittleEndian.PutUint32(u.loan[8:], 0x1000)
	binary.LittleEndian.PutUint32(u.loan[40:], 76800)
	u.pty(t, 12, 0, 1, 0x402c542b, 44, 0)
	clear(u.loan[:44])
	u.pty(t, 12, 0, 0, 0x802c542a, 44, 0)
	if u.loan[12]&8 != 0 || binary.LittleEndian.Uint32(u.loan[36:]) != 76800 || binary.LittleEndian.Uint32(u.loan[40:]) != 76800 {
		t.Fatal("PTY endpoints disagree on flags or speed")
	}
	u.check(t, 3, 0x802c542a, 44, 0)
	if u.loan[12]&8 == 0 || binary.LittleEndian.Uint32(u.loan[40:]) != 38400 {
		t.Fatal("PTY state leaked to console")
	}
}
