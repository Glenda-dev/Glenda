package linux

import (
	"errors"
	"strings"
	"testing"
)

func executable() []byte {
	b := make([]byte, 128)
	copy(b, "\x7fELF\x02\x01\x01")
	le.PutUint16(b[16:], 2)
	le.PutUint16(b[18:], uint16(ARM64))
	le.PutUint32(b[20:], 1)
	le.PutUint64(b[24:], 0x10078)
	le.PutUint64(b[32:], 64)
	le.PutUint16(b[52:], 64)
	le.PutUint16(b[54:], 56)
	le.PutUint16(b[56:], 1)
	h := b[64:]
	le.PutUint32(h, 1)
	le.PutUint32(h[4:], 5)
	le.PutUint64(h[16:], 0x10000)
	le.PutUint64(h[32:], 128)
	le.PutUint64(h[40:], Page+1)
	le.PutUint64(h[48:], Page)
	return b
}

func TestExecAndLimits(t *testing.T) {
	l := Launch{Machine: ARM64, StackTop: UserLimit, Args: []string{"app"}, ExecName: "/app", Random: [16]byte{42}}
	b := executable()
	p, err := Prepare(l, b, "", nil)
	if err != nil || p.PC != 0x10078 || len(p.Program.Loads[0].Data) != Page*2 {
		t.Fatal(err)
	}
	b[0] = 0
	if p.Program.Loads[0].Data[0] != 127 {
		t.Fatal("retained input")
	}
	for _, tc := range []struct {
		offset int
		value  uint64
		want   error
	}{
		{32, ^uint64(0), ErrELF}, {68, 7, ErrWX}, {72, ^uint64(0), ErrLayout}, {80, 0, ErrLayout}, {80, UserLimit - Page, ErrLayout}, {96, 129, ErrLayout}, {104, 127, ErrLayout}, {104, maxImageBytes + 1, ErrLayout}, {112, 3, ErrLayout}, {24, 0x10080, ErrLayout},
	} {
		b := executable()
		le.PutUint64(b[tc.offset:], tc.value)
		if _, err := Prepare(l, b, "", nil); !errors.Is(err, tc.want) {
			t.Fatal(tc, err)
		}
	}
	for _, arg := range []string{"abc\x00", strings.Repeat("a", 32*Page)} {
		l.Args = []string{arg}
		if _, err := Prepare(l, executable(), "", nil); !errors.Is(err, ErrStack) {
			t.Fatal(err)
		}
	}
}

func FuzzInterpreter(f *testing.F) {
	f.Add(executable())
	f.Fuzz(func(t *testing.T, b []byte) {
		_, _ = Interpreter(b, ARM64, 0x40000000)
	})
}
