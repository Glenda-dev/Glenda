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

// A device that cannot withdraw an incomplete WRITE registration. Only the
// methods used during BEGIN can run on this test double.
type incompleteRegistration struct {
	QueuePair
	Staging
	window           Window
	exposed, revoked int
}

func (d *incompleteRegistration) ExposeWrite(int) (Registration, error) {
	d.exposed++
	return d, nil
}
func (d *incompleteRegistration) Window() Window { return d.window }
func (d *incompleteRegistration) Revoke() ([]byte, error) {
	d.revoked++
	return nil, ErrClosed
}

func TestUncertainRegistrationStaysCharged(t *testing.T) {
	a := receiverFixture(4)
	d := &incompleteRegistration{window: Window{Address: 4096, Bytes: 2048, RKey: 2}}
	a.cfg.Profile = 1
	a.lanes[BusinessLane] = &lane{rc: d}
	req := Transfer{Purpose: 4, Mode: 2, Bytes: 4096, Context: ID{1, 1}}
	f := Frame{Kind: Bulk, Internal: true, Method: Begin, Op: Op{1, 1}, Remaining: Unlimited, Body: req.encode()}
	for range 2 {
		if raw, st := a.bulk(BusinessLane, f); st != -21 || len(raw) != 0 {
			t.Fatal("uncertain registration published", st)
		}
	}
	if d.exposed != 1 || d.revoked != 1 || a.inbound.used != req.Bytes || len(a.inbound.free) != 0 {
		t.Fatal("released unverified capacity")
	}
	f.Op.Serial++
	if _, st := a.bulk(BusinessLane, f); st != -9 || d.exposed != 1 {
		t.Fatal("capacity was regranted", st)
	}
}

func TestDuplicateBeginCannotPublishInvalidWindow(t *testing.T) {
	a := receiverFixture(4)
	d := &incompleteRegistration{window: Window{Address: 4096, Bytes: 4096, RKey: 2}}
	a.cfg.Profile = 1
	a.lanes[BusinessLane] = &lane{rc: d}
	req := Transfer{Purpose: 4, Mode: 2, Bytes: 4096, Context: ID{1, 1}}
	f := Frame{Kind: Bulk, Internal: true, Method: Begin, Op: Op{1, 1}, Remaining: Unlimited, Body: req.encode()}
	raw, st := a.bulk(BusinessLane, f)
	if st != 0 || len(raw) != 40 {
		t.Fatal(st)
	}
	d.window.Bytes--
	if r, status := a.bulk(BusinessLane, f); status != -21 || len(r) != 0 {
		t.Fatal("invalid window was returned", status)
	}
	d.window.Bytes++
	f.Method, f.Body = Release, raw[:16]
	if _, status := a.bulk(BusinessLane, f); status != -21 || a.inbound.used != req.Bytes {
		t.Fatal("unproved reuse", status)
	}
}
