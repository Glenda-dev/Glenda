package nginx

import (
	w "glenda/services/management/wait"
	"testing"
	"testing/fstest"
)

func TestMixedPinnedObservations(t *testing.T) {
	var cmd w.Command
	cmd.Method = 1
	cmd.Input = le.AppendUint64(nil, 3|1<<32)
	cmd.Input = le.AppendUint64(cmd.Input, 3|4<<32)
	if _, err := interests(cmd); err != w.Denied {
		t.Fatal("low-only delegated")
	}
	cmd.Input = le.AppendUint64(cmd.Input, FirstFD|1<<32)
	v, err := interests(cmd)
	if err != nil || len(v.low()) != 1 || v.low()[0] != 3|5<<32 {
		t.Fatal("duplicate poll interests", err)
	}
	row := func(fd, ready, key uint64) []byte {
		return le.AppendUint64(le.AppendUint64(nil, fd|5<<32), ready|key<<32)
	}
	good := row(3, 4, 123)
	if err = v.refresh(good, true); err != nil {
		t.Fatal(err)
	}
	for _, bad := range [][]byte{nil, append(good, good...), row(4, 4, 123), row(3, 1, 0), row(3, 1, 1<<31), row(3, 1<<16, 123)} {
		if v.refresh(bad, false) != w.Denied || v[3].generation != 1 || v[3].value != 4 {
			t.Fatal("malformed observation changed original wait")
		}
	}
	if v.refresh(row(3, 1, 124), false) != nil || v[3].value != w.InvalidFD || v[3].logical != 123 {
		t.Fatal("stale identity followed replacement")
	}
	if _, err := observeLocal(nil, v.low()); err != w.Denied {
		t.Fatal("unbound poller")
	}
}

func TestMixedOriginalWait(t *testing.T) {
	var result [4096]byte
	writes := 0
	s, e := New(Config{Local: 2, Master: 2, Worker: 3, Machine: 62, Admit: func() bool { return true }, Peer: func(uint64) uint64 { return 33 }, LoadWord: func(uint64) (uint32, error) { return 0, nil }, WaitResult: func(_, off uint64, p []byte) error { writes++; copy(result[off:], p); return nil }})
	if e != nil {
		t.Fatal(e)
	}
	if e = s.Provide(fstest.MapFS{}, new(fakeStream)); e != nil {
		t.Fatal(e)
	}
	a := &s.authority
	high := a.install(&descriptor{kind: event}).value
	const low = 3 | 1<<32
	observed := func(key uint64) []byte { return le.AppendUint64(le.AppendUint64(nil, low), key<<32) }
	open := operation{identity: identity{3, 3, factoryHandle}, method: 1, sender: 1, arg: [7]uint64{workerEpoch, 2, 1}}
	if a.execute(t.Context(), open).code != 0 {
		t.Fatal("open")
	}
	input := le.AppendUint64(le.AppendUint64(le.AppendUint64(nil, low), high|1<<32), low)
	submit := operation{identity: identity{3, 3, readyHandle}, method: 1, sender: 1, arg: [7]uint64{workerEpoch, 3, 0, 0, 3, 0, 16}, in: append(input, observed(123)...)}
	if a.execute(t.Context(), submit).code != 0 {
		t.Fatal("publish")
	}
	op := w.Op{Epoch: workerEpoch, Serial: 3}
	if asks := s.lowVector(3, op); len(asks) != 1 || asks[0] != low || len(s.lowVector(4, op)) != 0 {
		t.Fatal("original low interests")
	}
	query := operation{identity: identity{3, 3, portBase + 3}, method: 7, sender: 1, arg: [7]uint64{workerEpoch, 3}}
	if a.execute(t.Context(), query).code == 0 || writes != 0 {
		t.Fatal("missing observations")
	}
	query.in = observed(123)
	if a.execute(t.Context(), query).value != 2 || writes != 0 {
		t.Fatal("original should be pending")
	}
	query.in = observed(124)
	if a.execute(t.Context(), query).value != 3 || writes != 2 || le.Uint64(result[64:]) != 2 || le.Uint16(result[120:]) != 32 || le.Uint16(result[122:]) != 0 || le.Uint16(result[124:]) != 32 {
		t.Fatal("replacement must invalidate both slots")
	}
}
