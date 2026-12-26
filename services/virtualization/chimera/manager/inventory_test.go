package manager

import "testing"

func TestSnapshotAtomicityAndLifetime(t *testing.T) {
	var m Manager
	submit := func(w [32]uint64, want uint64) uint64 {
		t.Helper()
		saved := m
		rc := m.Dispatch(&w)
		if rc != want || rc != 0 && (saved != m || w[28] != 0) {
			t.Fatalf("op=%d got %d want %d", w[0], rc, want)
		}
		return w[28]
	}
	initial := [32]uint64{Snapshot, 1, report, 0, 0, 1, 7, 1, 1, 1}
	submit(initial, 0)
	submit(initial, 0)
	for i, x := range m.devices.view[:3] {
		id := uint64(i + 1)
		if x.Item != id || x.Kind != id || x.Epoch != 1 {
			t.Fatal(x)
		}
	}
	submit([32]uint64{Snapshot, 1, report, 0, 0, 2, 7, 2, 2, 0}, Invalid)
	submit([32]uint64{Snapshot, 1, report, 0, 0, 1, 7, 1, 1, 3}, Conflict)
	submit([32]uint64{Snapshot, 1, audit, 0, 0, 2, 6, 0, 2, 2}, Denied)
	token := submit([32]uint64{Reserve, 1, report, 8, 2, 1, 1, 3, 1}, 0)
	submit([32]uint64{Reserve, 1, report, 7, 2, 1, 1, 3, 1}, Conflict)
	submit([32]uint64{Reserve, 1, report, 7, 2, 1, 4, 1, 1}, Denied)
	submit([32]uint64{Snapshot, 1, report, 0, 0, 2, 6, 0, 2, 2}, 0)
	submit([32]uint64{Snapshot, 1, report, 0, 0, 3, 7, 1, 3, 3}, Stale)
	submit([32]uint64{Publish, 1, report, 8, 2, 2, token}, Stale)
	submit([32]uint64{Snapshot, 1, report, 0, 0, 3, 7, 3, 3, 3}, 0)
	submit([32]uint64{Reserve, 1, report, 7, 2, 3, 1, 3, 3}, Conflict)
	submit([32]uint64{Settle, 1, report, 8, 2, 0, token, 0, 1}, 0)
	fresh := submit([32]uint64{Reserve, 1, report, 7, 2, 3, 1, 3, 3}, 0)
	if fresh == token || fresh == 0 {
		t.Fatal("token reuse")
	}
	submit([32]uint64{Open, 1, report, 8, 2, 3, fresh, 1}, Stale)
	submit([32]uint64{Settle, 1, report, 7, 2, 0, fresh, 0, 1}, 0)
	submit(initial, Stale)
}

func TestPrepareConflictRollsBack(t *testing.T) {
	var m Manager
	if m.Dispatch(&[32]uint64{Snapshot, 1, report, 0, 0, 1, 7, 1, 1, 1}) != 0 {
		t.Fatal("view")
	}
	w := approval(1, 2)
	if m.Dispatch(&w) != 0 {
		t.Fatal("plan")
	}
	for i := 0; i < len(m.devices.leases)-1; i++ {
		if m.Dispatch(&[32]uint64{Reserve, 1, report, 9, uint64(i + 1), 1, 2, 1, 1}) != 0 {
			t.Fatal("shared NIC")
		}
	}
	w[0], w[2] = Prepare, launch
	if rc := m.Dispatch(&w); rc != NoResource || m.state != 0 || m.tokens != [3]uint64{} || m.devices.leases[len(m.devices.leases)-1].token != 0 {
		t.Fatalf("partial preparation rc=%d", rc)
	}
}
