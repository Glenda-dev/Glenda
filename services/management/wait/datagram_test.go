package wait

import (
	"errors"
	"glenda/services/management/control"
	"testing"
)

func TestPacketSelection(t *testing.T) {
	q, err := NewChannel(Datagram, ref(44), 8, 0)
	if err != nil || q.Offer(nil, []byte{1}) != nil || q.Offer([]byte("abcdefgh"), []byte{2, 3}) != nil {
		t.Fatal("queue setup")
	}
	if rd, wr := q.PacketReady(); !rd || wr {
		t.Fatal("unread zero packet")
	}
	if _, n, e := q.ReceivePacket(3, false); n != 0 || e != nil {
		t.Fatal("zero packet", e)
	}
	first, n, e := q.ReceivePacket(3, true)
	if e != nil || n != 8 || string(first.Bytes) != "abc" {
		t.Fatal("peek", first, n, e)
	}
	first.Bytes[0] = '!'
	first.Address[0] = 42
	second, n, e := q.ReceivePacket(5, false)
	if e != nil || n != 8 || string(second.Bytes) != "abcde" || second.Address[0] != 2 {
		t.Fatal("snapshot alias", second, n, e)
	}
	if _, _, e = q.ReceivePacket(5, false); !errors.Is(e, control.ErrAgain) {
		t.Fatal("duplicate")
	}
	for i := 0; i < 8; i++ {
		if q.Offer(nil, nil) != nil {
			t.Fatal("zero packet quota")
		}
	}
	if q.Offer(nil, nil) != Full {
		t.Fatal("unbounded empty packet queue")
	}
}
