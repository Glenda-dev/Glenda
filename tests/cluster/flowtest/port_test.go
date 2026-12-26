package flowtest

import (
	"testing"

	"glenda/services/network/portal"
)

func TestBlockedReadAndStaleAcknowledgement(t *testing.T) {
	var p consumer
	a := portal.Peer{Node: 1, Boot: 8}
	c := portal.Peer{Node: 3, Boot: 12}
	if err := p.arm(a, c); err != nil {
		t.Fatal(err)
	}
	if _, ready := p.read.Query(); ready || p.claim != 0 {
		t.Fatal("premature result")
	}
	if err := p.complete(); err != nil {
		t.Fatal(err)
	}
	for _, id := range []uint64{p.claim + 1, p.claim, p.claim} {
		b, status := p.ack(id)
		r, err := portal.ParseResult(b)
		if status != 0 || err != nil || p.acked != (id == p.claim) || (r.Business == 3) != (id != p.claim) {
			t.Fatal(status, err, r.Business, p.acked)
		}
	}
}
