package nginx

import (
	"testing"
	"testing/fstest"
)

func TestDatagramPair(t *testing.T) {
	s, err := New(Config{Local: 2, Master: 2, Worker: 3, Machine: 62, Admit: func() bool { return true }, Peer: func(uint64) uint64 { return 3 }})
	if err != nil {
		t.Fatal(err)
	}
	if err = s.Provide(fstest.MapFS{}, new(fakeStream)); err != nil {
		t.Fatal(err)
	}
	send := func(pid uint64, method uint32, fd, flags uint64, input []byte, max uint32) answer {
		return s.authority.execute(t.Context(), operation{identity: identity{pid, pid, Socket}, sender: 1, method: method, arg: [7]uint64{fd, flags}, in: input, limit: max})
	}
	if send(2, 2, 1, 0x802, nil, 8).code == 0 || send(3, 2, 1, 2, nil, 8).code == 0 {
		t.Fatal("wrong process or flags")
	}
	r := send(3, 2, 1, 0x802, nil, 8)
	if r.code != 0 || len(r.out) != 8 {
		t.Fatal("pair", r)
	}
	left, right := uint64(le.Uint32(r.out)), uint64(le.Uint32(r.out[4:]))
	if send(2, 9, left, 0, nil, 0).code != denied || send(3, 9, left, 0, make([]byte, pipeCapacity+1), 0).code != 90 {
		t.Fatal("cross-process or oversize send")
	}
	if send(3, 9, left, 0, nil, 0).code != 0 || send(3, 9, left, 0, []byte("abc"), 0).value != 3 {
		t.Fatal("send")
	}
	if send(2, 10, right, 0, nil, 1).code != denied {
		t.Fatal("cross-process read")
	}
	for _, flags := range []uint64{2, 0} {
		if r = send(3, 10, right, flags, nil, 1); r.code != 0 || r.value != 0 {
			t.Fatal("zero packet", r)
		}
	}
	if r = send(3, 10, right, 34, nil, 1); r.value != 3 || string(r.out) != "a" {
		t.Fatal("peek", r)
	}
	if r = send(3, 10, right, 0, nil, 2); r.value != 2 || string(r.out) != "ab" {
		t.Fatal("consume", r)
	}
	if send(3, 10, right, 0, nil, 1).code != again {
		t.Fatal("retained tail")
	}
	if send(3, 9, right, 0, []byte("x"), 0).value != 1 || send(3, 10, left, 32, nil, 0).value != 1 {
		t.Fatal("empty receive buffer")
	}
	a := &s.authority
	if a.close(t.Context(), uint32(left), a.fds[uint32(left)]).code != 0 || send(3, 9, right, 0, nil, 0).code != 111 {
		t.Fatal("closed peer")
	}
}
