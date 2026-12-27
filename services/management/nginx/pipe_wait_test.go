package nginx

import (
	"bytes"
	"testing"
	"testing/fstest"
)

func TestPipeReadGrant(t *testing.T) {
	var result [4096]byte
	writes := 0
	s, e := New(Config{Local: 2, Master: 2, Worker: 3, Machine: 62, Admit: func() bool { return true }, Peer: func(uint64) uint64 { return 33 }, LoadWord: func(uint64) (uint32, error) { return 0, nil }, WaitResult: func(tid, off uint64, p []byte) error {
		if tid != 3 {
			t.Fatal("wrong result owner")
		}
		writes++
		copy(result[off:], p)
		return nil
	}})
	if e != nil {
		t.Fatal(e)
	}
	if e = s.Provide(fstest.MapFS{}, new(fakeStream)); e != nil {
		t.Fatal(e)
	}
	a := &s.authority
	call := func(q operation) answer { return a.execute(t.Context(), q) }
	r := call(operation{identity: identity{3, 3, Wait}, sender: 1, method: 1, arg: [7]uint64{nonblock}, limit: 8})
	rd, wr := le.Uint32(r.out), le.Uint32(r.out[4:])
	payload := bytes.Repeat([]byte{75}, 100)
	if a.fds[wr].pipeWrite(payload).value != 100 {
		t.Fatal("pipe setup")
	}
	input := make([]byte, 40)
	le.PutUint32(input[4:], 3)
	for i, n := range []uint64{64, 128, 64} {
		le.PutUint64(input[16+i*8:], n)
	}
	req := operation{identity: identity{3, 3, pipeHandle}, sender: 1, method: 1, arg: [7]uint64{workerEpoch, 3, 1 << 32, 0, 256, uint64(rd)}, in: input}
	if call(req).code == 0 {
		t.Fatal("unpublished port")
	}
	if call(operation{identity: identity{3, 3, factoryHandle}, sender: 1, method: 1, arg: [7]uint64{workerEpoch, 2, 1}}).code != 0 {
		t.Fatal("open")
	}
	for i := 0; i < 7; i++ {
		bad := req
		bad.arg[1] += 10 + uint64(i)
		switch i {
		case 0:
			bad.tid = 4
		case 1:
			bad.pid = 2
		case 2:
			bad.arg[5] = uint64(wr)
		case 3:
			bad.arg[4] = 255
		case 4:
			bad.arg[2] = 0
		case 5:
			bad.method = 2
		case 6:
			bad.arg[5] = a.install(&descriptor{kind: event}).value
		}
		answer := call(bad)
		if answer.code == 0 || (i == 6 && answer.code != 4) || writes != 0 {
			t.Fatal("wrong authority or unsupported fallback", i, answer)
		}
	}
	if call(req).code != 0 || call(req).code != 0 || writes != 2 || le.Uint64(result[64:]) != 100 || le.Uint64(result[80:]) != 100 || le.Uint32(result[88:]) != 100 || !bytes.Equal(result[136:236], payload) {
		t.Fatal("wrong result", writes)
	}
	take := operation{identity: identity{3, 3, portBase + 3}, sender: 1, method: 1, arg: [7]uint64{workerEpoch, 5}, limit: 64}
	first, second := call(take), call(take)
	if first.code != 0 || second.code != 0 || len(first.out) != 64 || !bytes.Equal(first.out, second.out) || writes != 2 {
		t.Fatal("duplicate batch")
	}
	if a.fds[rd].pipeRead(256).code != again {
		t.Fatal("same bytes readable twice")
	}
	if a.close(t.Context(), rd, a.fds[rd]).code != 0 || a.install(&descriptor{kind: event}).value != uint64(rd) {
		t.Fatal("replacement")
	}
	if call(req).code != 0 || writes != 2 {
		t.Fatal("repeat followed replaced descriptor")
	}
	altered := req
	altered.arg[5] = uint64(wr)
	if call(altered).code != 8 {
		t.Fatal("changed grant escaped conflict")
	}
	ack := operation{identity: take.identity, sender: 1, method: 3, arg: [7]uint64{le.Uint64(first.out)}}
	if call(ack).code != 0 || call(ack).code != 0 || writes != 2 {
		t.Fatal("ack")
	}
	if call(req).code != 0 || writes != 2 {
		t.Fatal("repeat after ack followed replaced descriptor")
	}
}
