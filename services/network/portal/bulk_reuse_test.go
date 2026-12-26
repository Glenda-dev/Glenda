package portal

import (
	"bytes"
	"testing"
)

func TestSlotReuseKeepsExactOldReceipts(t *testing.T) {
	const count = 3*shortHistory + 1
	a := receiverFixture(count)
	first, req, old := stagedFixture(t, a, 1)
	other, _, held := stagedFixture(t, a, 2)
	releaseFixture(t, a, first, old)
	for i := 3; i <= count; i++ {
		f, transfer, token := stagedFixture(t, a, i)
		if token.Slot != old.Slot || token.Generation == old.Generation || token.Slot == held.Slot {
			t.Fatal(i, token)
		}
		// Duplicate begin and changed length on the same live identity.
		if raw, status := a.bulk(BusinessLane, f); status != 0 || getToken(raw) != token {
			t.Fatal(status)
		}
		changed := transfer
		changed.Bytes++
		bad := f
		bad.Body = changed.encode()
		if _, status := a.bulk(BusinessLane, bad); status != Conflict {
			t.Fatal("changed begin", status)
		}
		// A lost release may be repeated while a new operation owns the slot.
		releaseFixture(t, a, first, old)
		bad = f
		bad.Method, bad.Body = Release, make([]byte, 16)
		putToken(bad.Body, old)
		if _, status := a.bulk(BusinessLane, bad); status != -5 {
			t.Fatal("stale operation", status)
		}
		if !bytes.Equal(a.inbound.lookup(token).data, make([]byte, transfer.Bytes)) || a.inbound.used != 2*transfer.Bytes {
			t.Fatal("replacement disturbed")
		}
		if _, status := a.bulk(BusinessLane, first); status != -6 {
			t.Fatal("expired op resurrected", status)
		}
		if _, err := a.Take(old, first, req); err != ErrDenied {
			t.Fatal(err)
		}
		if raw, status := a.bulk(BusinessLane, other); status != 0 || getToken(raw) != held {
			t.Fatal("unrelated claim lost", status)
		}
		releaseFixture(t, a, f, token)
	}
	if a.inbound.high != 2 || len(a.inbound.records) != count || len(a.inbound.byName) != count {
		t.Fatal("incorrect inventory")
	}
	// The cap applies to retained identities, not just the current byte count.
	next := first
	next.Op.Serial = count + 1
	if _, status := a.bulk(BusinessLane, next); status != -9 {
		t.Fatal("unbounded history", status)
	}
	releaseFixture(t, a, other, held)
	if a.inbound.used != 0 || len(a.inbound.free) != 2 {
		t.Fatal("duplicate release produced an extra credit")
	}
}

func TestSealedLookupAfterHistoryPromotion(t *testing.T) {
	a := receiverFixture(shortHistory + 4)
	f, req, id := stagedFixture(t, a, 1)
	for i := 2; i < shortHistory+4; i++ {
		parent, _, token := stagedFixture(t, a, i)
		releaseFixture(t, a, parent, token)
	}
	body := make([]byte, 24)
	putToken(body, id)
	f.Method, f.Body = Chunk, append(body, []byte("contents")...)
	if _, status := a.bulk(BusinessLane, f); status != 0 {
		t.Fatal(status)
	}
	le.PutUint64(body[16:], 8)
	f.Method, f.Body = Seal, body
	if _, status := a.bulk(BusinessLane, f); status != 0 {
		t.Fatal(status)
	}
	bad := req
	bad.Bytes++
	if _, _, err := a.TakeSealed(f, bad); err != ErrDenied {
		t.Fatal(err)
	}
	got, data, err := a.TakeSealed(f, req)
	if err != nil || got != id || string(data) != "contents" {
		t.Fatal(got, err)
	}
	if err = a.Finish(id); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(data, make([]byte, 8)) {
		t.Fatal("staging not cleared")
	}
	if err = a.Finish(id); err != ErrDenied {
		t.Fatal(err)
	}
}
