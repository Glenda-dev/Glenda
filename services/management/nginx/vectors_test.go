package nginx

import (
	"testing"
	"testing/fstest"
)

func TestReadyLevelsBindOnce(t *testing.T) {
	for _, fault := range []string{"valid", "disconnected", "new-boot", "revoked", "different-thread", "closed"} {
		t.Run(fault, func(t *testing.T) { checkReadyLevels(t, fault) })
	}
}
func checkReadyLevels(t *testing.T, fault string) {
	epoch := uint64(33)
	live := true
	var result [4096]byte
	writes := 0
	s, e := New(Config{Local: 2, Master: 2, Worker: 3, Machine: 62, Admit: func() bool { return live }, Peer: func(id uint64) uint64 { return epoch }, LoadWord: func(uint64) (uint32, error) { return 0, nil }, WaitResult: func(_, off uint64, p []byte) error { writes++; copy(result[off:], p); return nil }})
	if e != nil {
		t.Fatal(e)
	}
	if e = s.Provide(fstest.MapFS{}, new(fakeStream)); e != nil {
		t.Fatal(e)
	}
	a := &s.authority
	ctx := t.Context()
	fd := a.install(&descriptor{kind: event}).value
	old := a.fds[uint32(fd)]
	a.fds[uint32(fd)+1] = old
	call := func(k identity, method uint32, id uint64, in []byte) answer {
		arg := [7]uint64{workerEpoch, id}
		if k.h == factoryHandle {
			arg[2] = 1
		}
		if k.h == readyHandle {
			arg[4] = 1
		}
		return a.execute(ctx, operation{identity: k, method: method, sender: 1, arg: arg, in: in})
	}
	ready := identity{3, 3, readyHandle}
	query := identity{3, 3, portBase + 3}
	poll := le.AppendUint64(nil, fd|1<<32)
	if call(ready, 1, 3, poll).code == 0 {
		t.Fatal("unpublished port")
	}
	if call(identity{3, 3, factoryHandle}, 1, 2, nil).code != 0 {
		t.Fatal("factory")
	}
	if call(identity{2, 2, readyHandle}, 1, 3, poll).code == 0 || call(ready, 1, 3, le.AppendUint64(nil, 3|1<<32)).code == 0 {
		t.Fatal("wrong actor or local descriptor")
	}
	if call(ready, 1, 4, poll).code != 0 || call(query, 7, 4, nil).value != 2 {
		t.Fatal("registration")
	}
	a.close(ctx, uint32(fd), old)
	if a.install(&descriptor{kind: event, counter: 1}).value != fd || call(query, 7, 4, nil).value != 2 {
		t.Fatal("rebound to new description")
	}
	old.counter = 1
	switch fault {
	case "disconnected":
		epoch = 0
	case "new-boot":
		epoch = 34
	case "revoked":
		live = false
	case "different-thread":
		query.tid = 4
	case "closed":
		a.close(ctx, uint32(fd+1), old)
		if call(query, 7, 4, nil).value != 3 || le.Uint16(result[104:]) != 32 || writes != 2 {
			t.Fatal("expected POLLNVAL for final close")
		}
		return
	}
	if fault != "valid" {
		if call(query, 7, 4, nil).code == 0 || writes != 0 {
			t.Fatal("unqualified route delivered result", fault)
		}
		return
	}
	if call(query, 7, 4, nil).value != 3 || le.Uint64(result[64:]) != 1 || le.Uint16(result[104:]) != 1 || writes != 2 {
		t.Fatal("wrong original result", writes)
	}
	if call(query, 7, 4, nil).value != 3 || writes != 2 {
		t.Fatal("repeated delivery")
	}
}
