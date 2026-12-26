package guest

import (
	"glenda/services/virtualization/chimera/khi"
	"testing"
)

// Publish a cancellation in the same batch as admission. The producer
// deliberately predicts a private ID to exercise the precommit path. The
// official adapter obtains all actual IDs from the receipt, never predicts.
func checkSlowRecords(t *testing.T, q *khi.Ring, notify func()) {
	t.Helper()
	publish := func(op khi.Op, target, gen, arg uint64) uint64 {
		t.Helper()
		n, r := q.Publish(khi.Request{Op: op, Target: target, Gen: gen, P: [4]uint64{arg}})
		if r != khi.OK {
			t.Fatal(n, r)
		}
		return n
	}
	reap := func(seq uint64, status khi.Status, words ...uint64) {
		t.Helper()
		response, ok := q.Reap()
		var expected [6]uint64
		copy(expected[:], words)
		if ok != khi.OK || response.Seq != seq || response.Status != status || response.R != expected {
			t.Fatal(response, ok, seq, status, expected)
		}
	}
	control := func(op khi.Op, target, gen, arg uint64, status khi.Status, words ...uint64) uint64 {
		t.Helper()
		seq := publish(op, target, gen, arg)
		notify()
		reap(seq, status, words...)
		return seq
	}
	original := publish(khi.DeviceState, 3, 1, 2)
	publish(khi.Poll, 1, 3, original)
	publish(khi.Forget, 1, 3, original)
	publish(khi.Cancel, 1, 3, original)
	notify()
	reap(original, khi.Pending, 1)
	reap(original+1, khi.Pending, 1)
	reap(original+2, khi.Busy)
	reap(original+3, khi.OK)
	control(khi.Poll, 1, 3, original, khi.Cancelled)
	control(khi.Poll, 1, 4, original, khi.Stale)
	control(khi.Forget, 1, 3, original, khi.OK)
	control(khi.Poll, 1, 3, original, khi.Stale)
	if machine.kh.catalog != 1 || machine.devices[network].binding != 1 {
		t.Fatal("cancel changed device")
	}
	var receipts [64]uint64
	for i := uint64(0); i < 64; i++ {
		receipts[i] = control(khi.DeviceState, 3, i+1, 2, khi.Pending, i+2)
	}
	control(khi.DeviceState, 3, 65, 2, khi.NoResource)
	control(khi.DeviceState, 3, 65, 0, khi.OK, 1, 1, 0, 1, 65)
	control(khi.Poll, 2, 3, receipts[1], khi.Stale)
	control(khi.Cancel, 2, 3, receipts[0], khi.OK)
	if machine.notifyDevice(3, 1, 0, 1) != -4 {
		t.Fatal("late queue notification")
	}
	for i := uint64(64); i > 0; i-- {
		control(khi.Poll, i+1, 3, receipts[i-1], khi.OK, 1, 1, 0, 1, i+1)
		control(khi.Forget, i+1, 3, receipts[i-1], khi.OK)
		control(khi.Forget, i+1, 3, receipts[i-1], khi.Stale)
	}
	final := control(khi.DeviceState, 3, 65, 2, khi.Pending, 66)
	control(khi.Poll, 66, 3, final, khi.OK, 1, 1, 0, 1, 66)
	control(khi.Forget, 66, 3, final, khi.OK)
}
