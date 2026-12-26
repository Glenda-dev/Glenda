package manager

import "testing"

// Separate provider generations collide on the same physical slot until
// both the old DMA and the outstanding software reference have drained.
func TestViewReservationAndQuarantine(t *testing.T) {
	var r Resources
	a, b := Key{7, 1}, Key{8, 1}
	x := Resource{Item: 1, Epoch: 1, Branch: 3, Partition: 4, Kind: 4, Rights: 3, Imported: true, Ready: true, Address: 0x80, Isolation: 9, Reset: 10}
	rule := Rule{3, 4, 4, 3, 3, 1}
	expect := func(got, want uint64) {
		t.Helper()
		if got != want {
			t.Fatalf("status %d want %d", got, want)
		}
	}
	expect(r.Update(x), 0)
	v := r.Version()
	expect(r.Update(x), 0)
	expect(r.Version(), v)
	lease, rc := r.Reserve(a, v, 1, 1, 1, rule)
	expect(rc, 0)
	again, rc := r.Reserve(a, v, 1, 1, 1, rule)
	expect(rc, 0)
	expect(again, lease)
	_, rc = r.Reserve(a, v, 1, 1, 3, rule)
	expect(rc, Denied)
	_, rc = r.Reserve(b, v, 1, 1, 3, rule)
	expect(rc, Conflict)
	x.Imported = false
	expect(r.Update(x), 0)
	expect(r.Publish(a, lease, v), Stale)
	expect(r.Open(a, lease, 1), Closed)
	x.Imported = true
	expect(r.Update(x), Stale)
	x.Epoch++
	expect(r.Update(x), 0)
	_, rc = r.Reserve(b, r.Version(), 1, 2, 3, rule)
	expect(rc, Conflict)
	expect(r.Settle(a, lease, 0, true), 0)
	next, rc := r.Reserve(b, r.Version(), 1, 2, 3, rule)
	expect(rc, 0)
	expect(r.Publish(b, next, r.Version()), 0)
	expect(r.Open(b, next, 3), 0)
	expect(r.Settle(b, next, 0, false), Busy)
	expect(r.Settle(b, next, 8, true), Busy)
	expect(r.Open(b, next, 1), Closed)
	expect(r.Release(b, next), 0)
	expect(r.Settle(b, next, 8, true), Busy)
	x.Epoch++
	expect(r.Update(x), 0)
	_, rc = r.Reserve(a, r.Version(), 1, 3, 3, rule)
	expect(rc, Conflict)
	expect(r.Settle(b, next, 0, true), 0)
	fresh, rc := r.Reserve(a, r.Version(), 1, 3, 3, rule)
	expect(rc, 0)
	expect(r.Publish(a, fresh, r.Version()), 0)
	expect(r.Release(b, next), Stale)
	expect(r.Settle(b, next, 0, true), Stale)
	expect(r.Open(a, fresh, 3), 0)
	expect(r.Release(a, fresh), 0)
	expect(r.Settle(a, fresh, 0, false), 0)
	if got := r.view[0]; got != x {
		t.Fatal("stop destroyed the independent view")
	}
}
func TestSharedViewDistinctApprovals(t *testing.T) {
	var r Resources
	a, b := Key{1, 1}, Key{2, 7}
	x := Resource{Item: 1, Epoch: 1, Branch: 1, Partition: 4, Kind: 1, Rights: 3, Imported: true, Ready: true}
	if r.Update(x) != 0 {
		t.Fatal()
	}
	full := Rule{1, 4, 1, 3, 3, 1}
	ro := Rule{1, 4, 1, 3, 1, 1}
	v := r.Version()
	first, rc := r.Reserve(a, v, 1, 1, 3, full)
	if rc != 0 || r.Publish(a, first, v) != 0 {
		t.Fatal(rc)
	}
	if _, rc := r.Reserve(b, v, 1, 1, 3, ro); rc != Denied {
		t.Fatal(rc)
	}
	second, rc := r.Reserve(b, v, 1, 1, 1, ro)
	if rc != 0 || first == second || r.Publish(b, second, v) != 0 || r.Open(b, second, 2) != Denied || r.Open(b, first, 1) != Stale {
		t.Fatal(rc)
	}
	if r.Settle(a, first, 0, true) != 0 || r.Open(b, second, 1) != 0 {
		t.Fatal("cross-instance teardown")
	}
}
