package nginx

import (
	"bytes"
	"testing"
	"testing/fstest"
)

func TestPipeAuthority(t *testing.T) {
	s, e := New(Config{Local: 2, Master: 8, Worker: 11, Machine: 62, Admit: func() bool { return true }})
	if e != nil {
		t.Fatal(e)
	}
	if e = s.Provide(fstest.MapFS{}, new(fakeStream)); e != nil {
		t.Fatal(e)
	}
	a := &s.authority
	request := func(pid, h uint64, method uint32, args [7]uint64, data []byte, size uint32, code uint64) answer {
		t.Helper()
		q := operation{identity: identity{pid, pid, h}, sender: 1, method: method, arg: args, in: data, limit: size}
		r := a.execute(t.Context(), q)
		if r.code != code {
			t.Fatalf("pid=%d %d.%d got %d, want %d", pid, h, method, r.code, code)
		}
		return r
	}
	pair := func(pid, code uint64) []byte { return request(pid, Wait, 1, [7]uint64{0x80800}, nil, 8, code).out }
	pair(8, denied)
	f := pair(11, 0)
	r, w := uint64(le.Uint32(f)), uint64(le.Uint32(f[4:]))
	if r != FirstFD || w != FirstFD+1 {
		t.Fatal(r, w)
	}
	request(8, Files, 4, [7]uint64{r}, nil, 0, denied)
	request(8, Files, 2, [7]uint64{w}, []byte("a"), 0, denied)
	request(11, Files, 1, [7]uint64{r}, nil, 1, again)
	request(11, Files, 2, [7]uint64{r}, []byte("x"), 0, badfd)
	request(11, Files, 1, [7]uint64{w}, nil, 1, badfd)
	alias := request(11, Files, 6, [7]uint64{w}, nil, 0, 0).value
	request(11, Files, 4, [7]uint64{w}, nil, 0, 0)
	first := bytes.Repeat([]byte("x"), 4097)
	request(11, Files, 2, [7]uint64{alias}, first, 0, 0)
	request(11, Files, 2, [7]uint64{alias}, make([]byte, 4096), 0, again)
	next := bytes.Repeat([]byte("z"), 4097)
	if request(11, Files, 2, [7]uint64{alias}, next, 0, 0).value != 4095 {
		t.Fatal("wrong prefix")
	}
	request(11, Files, 4, [7]uint64{alias}, nil, 0, 0)
	p := le.AppendUint64(nil, r|1<<32)
	if request(11, Wait, 2, [7]uint64{}, p, 8, 0).out[6] != 17 {
		t.Fatal("data and hangup")
	}
	data := request(11, Files, 1, [7]uint64{r}, nil, 8192, 0)
	if !bytes.Equal(data.out, append(first, next[:4095]...)) {
		t.Fatal("pressure lost byte order")
	}
	if request(11, Files, 1, [7]uint64{r}, nil, 1, 0).value != 0 {
		t.Fatal("missing EOF")
	}
	request(11, Files, 4, [7]uint64{r}, nil, 0, 0)
	pair(11, 0)
	request(11, Files, 4, [7]uint64{r}, nil, 0, 0)
	request(11, Files, 2, [7]uint64{w}, []byte("y"), 0, 32)
	for len(a.fds) < 63 {
		a.install(&descriptor{kind: event})
	}
	pair(11, 24)
	if len(a.fds) != 63 {
		t.Fatal("half-created pair")
	}
}
