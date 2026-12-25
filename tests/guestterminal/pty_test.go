//go:build !glendaguest

package guestterminal_test

import (
	"encoding/binary"
	"testing"
)

func (u *uart) pty(t *testing.T, op, id, side, c, d uint64, want int64) {
	t.Helper()
	u.page[6], u.page[7] = c, d
	u.check(t, op, id, side, want)
}

func TestPTY(t *testing.T) {
	u := newUART(t)
	u.check(t, 6, 0, 0, 0)
	u.check(t, 6, 0, 0, 1)
	u.check(t, 13, 0, 0, 1)
	u.check(t, 8, 0, 1, -5)
	u.pty(t, 12, 1, 0, 0x80045430, 4, 0)
	if binary.LittleEndian.Uint32(u.loan[:]) != 1 {
		t.Fatal("PTY number")
	}
	u.pty(t, 12, 0, 0, 0x80045439, 4, 0)
	if u.loan[0] != 1 {
		t.Fatal("missing lock")
	}
	clear(u.loan[:4])
	u.pty(t, 12, 0, 0, 0x40045431, 4, 0)
	u.page[22], u.page[24], u.page[25] = 22, 22, 22
	u.check(t, 14, 2, 0, -6)
	u.check(t, 8, 0, 0, 0)
	u.check(t, 14, 2, 0, 1)
	u.page[25] = 23
	u.check(t, 14, 2, 0, -6)
	u.page[25] = 22
	u.pty(t, 12, 0, 1, 0x5429, 4, 0)
	if u.loan[0] != 22 {
		t.Fatal("PTY session")
	}
	u.pty(t, 9, 0, 0, 128, 1, -11)
	copy(u.loan[:], "foo\rbar\r")
	u.pty(t, 10, 0, 0, 8, 0, 8)
	u.pty(t, 11, 0, 1, 5, 0, 5)
	u.pty(t, 9, 0, 1, 128, 1, 4)
	if string(u.loan[:4]) != "foo\n" {
		t.Fatal("line one")
	}
	u.pty(t, 9, 0, 1, 128, 1, 4)
	if string(u.loan[:4]) != "bar\n" {
		t.Fatal("line two")
	}
	u.pty(t, 9, 0, 0, 128, 1, 10)
	if string(u.loan[:10]) != "foo\r\nbar\r\n" || u.out.Len() != 0 {
		t.Fatal("echo routed to wrong terminal")
	}
	copy(u.loan[:], "out\n")
	u.pty(t, 10, 0, 1, 4, 1, 4)
	u.pty(t, 9, 0, 0, 128, 1, 5)
	if string(u.loan[:5]) != "out\r\n" {
		t.Fatal("output mapping")
	}
	u.loan[0] = 3
	u.pty(t, 10, 0, 0, 1, 0, 1)
	u.check(t, 5, 0, 0, 22<<32|2)
	u.check(t, 7, 0, 0, 0)
	u.check(t, 5, 0, 0, 22<<32|1)
	u.check(t, 13, 0, 0, 0)
	u.pty(t, 9, 0, 1, 1, 1, 0)
	u.pty(t, 10, 0, 1, 1, 1, -5)
	u.pty(t, 11, 0, 1, 5, 0, 24)
	u.check(t, 7, 0, 1, 0)
	u.check(t, 6, 0, 0, 0)
	u.pty(t, 9, 0, 0, 128, 1, -11)
}

func TestConsoleHandoff(t *testing.T) {
	u := newUART(t)
	u.check(t, 3, 0x540f, 4, 0)
	u.check(t, 14, 2, 0, 0)
	u.page[22], u.page[24], u.page[25] = 42, 42, 42
	u.check(t, 14, 2, 0, -6)
	u.check(t, 14, 1, 0, 0)
	u.check(t, 3, 0x540f, 4, -25)
	u.check(t, 14, 0, 0, 0)
	u.check(t, 3, 0x540f, 4, 0)
	if u.loan[0] != 42 {
		t.Fatal("getty did not acquire console")
	}
	u.page[22], u.page[24], u.page[25] = 54, 54, 54
	u.check(t, 3, 0x540e, 0, -1)
	u.check(t, 15, 42, 0, 0)
	u.check(t, 3, 0x540e, 0, 0)
	u.check(t, 3, 0x5401, 36, 0)
	saved := u.loan
	clear(u.loan[:16])
	u.check(t, 3, 0x5402, 36, 0)
	u.in = "xnext\r"
	u.check(t, 5, 0, 0, 0)
	u.check(t, 1, 1, 0, 1)
	if u.loan[0] != 'x' || u.in != "next\r" {
		t.Fatal("raw read consumed following command")
	}
	u.loan = saved
	u.check(t, 3, 0x5402, 36, 0)
	u.check(t, 1, 16, 0, 5)
	if string(u.loan[:5]) != "next\n" {
		t.Fatal("mode restoration lost input")
	}
}

func TestPTYBackpressure(t *testing.T) {
	u := newUART(t)
	u.check(t, 6, 0, 0, 0)
	u.pty(t, 12, 0, 0, 0x40045431, 4, 0)
	u.check(t, 8, 0, 1, 0)
	u.check(t, 8, 0, 1, 0)
	u.pty(t, 10, 0, 1, 8192, 1, 8192)
	u.pty(t, 10, 0, 1, 1, 1, -11)
	u.pty(t, 11, 0, 1, 4, 0, 0)
	u.pty(t, 9, 0, 0, 8192, 1, 8192)
	u.check(t, 7, 0, 1, 0)
	u.pty(t, 9, 0, 0, 1, 1, -11)
	u.check(t, 7, 0, 1, 0)
	u.pty(t, 9, 0, 0, 1, 1, -5)
	u.pty(t, 11, 0, 0, 1, 0, 16)
}
