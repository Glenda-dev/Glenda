package control

import (
	"crypto/sha256"
	"slices"
	"testing"
)

var (
	a    = Peer{1, 11}
	b    = Peer{2, 12}
	c    = Peer{3, 13}
	root = Ref{ID{11, 101}, 0}
	vol  = Ref{ID{13, 102}, 0}
	op   = Op{11, 901}
)

type memory struct {
	data        []byte
	fail, after bool
}

func (m *memory) Load() ([]byte, error) { return slices.Clone(m.data), nil }
func (m *memory) Save(p []byte) error {
	if !m.fail || m.after {
		m.data = slices.Clone(p)
	}
	if m.fail {
		return ErrDisk
	}
	return nil
}

type env struct {
	memory
	self    Peer
	expired bool
}

func (e *env) local() Local {
	return Local{Cluster: [16]byte{33}, Self: e.self, Disk: &e.memory, Fresh: e.data == nil, Authorize: func(p Peer, q Request) bool { return p == a || p == b || p == c }, Admit: func(p Peer, q Request) bool { return !e.expired }}
}
func ok(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}
func call(t *testing.T, e Endpoint, p Peer, q Request) State {
	t.Helper()
	raw, err := q.MarshalBinary()
	ok(t, err)
	out, err := Dispatch(e, p, q.Method, q.Op, raw)
	ok(t, err)
	if len(out) == 0 {
		return State{}
	}
	s, err := ParseState(out)
	ok(t, err)
	return s
}
func reject(t *testing.T, e Endpoint, p Peer, q Request) {
	t.Helper()
	if _, err := e.Handle(p, q); err == nil {
		t.Fatal("accepted", p, q.Method)
	}
}

type testService struct {
	blocked  bool
	external uint32
	data     []byte
}

func (*testService) Prepare(q Request) bool                    { return q.Transfer.Schema == "glenda.test.State@1.0.0" }
func (x *testService) Block(_ Peer, q Request) ([]byte, error) { return x.data, nil }
func (*testService) Validate(t Transfer, blocks [][]byte) bool {
	return len(blocks) == 1 && len(blocks[0]) == 24
}
func (x *testService) Quiesce(r Ref, g uint64) error {
	if x.blocked {
		return ErrAgain
	}
	return nil
}
func (x *testService) External(q Request, r Ref, phase uint32) bool {
	return x.external == phase && r == vol
}
func (x *testService) Ready(q Request, blocks [][]byte) bool { return !x.blocked }

type device struct {
	busy               bool
	flushed, recovered int
}

func (d *device) Flush(Ref) error {
	if d.busy {
		return ErrAgain
	}
	d.flushed++
	return nil
}
func (d *device) Recover(Ref) error        { d.recovered++; return nil }
func (d *device) Ready(Request, Peer) bool { return !d.busy }

func TestIrreversible(t *testing.T) {
	for _, after := range []bool{false, true} {
		e1, e2, e3 := env{self: a}, env{self: b}, env{self: c}
		x := &testService{data: make([]byte, 24)}
		le.PutUint64(x.data, 4)
		le.PutUint64(x.data[8:], 1234)
		le.PutUint64(x.data[16:], 50)
		old, err := OpenOwner(e1.local(), root, a, 7, x)
		ok(t, err)
		next, err := OpenOwner(e2.local(), root, a, 7, x)
		ok(t, err)
		dev := new(device)
		session := Session{Volume: vol, Writer: a, Mount: root, MountGen: 7, Generation: 40}
		disk, err := OpenVolume(e3.local(), session, dev)
		ok(t, err)
		start := Request{Method: 20, Op: op, Object: root, Expected: 7, Transfer: Transfer{a, b, 8, "glenda.test.State@1.0.0", []Ref{vol}}}
		ok(t, old.Start(start))
		call(t, next, a, start)
		if next.Serving(8) || !old.Serving(7) {
			t.Fatal("early owner")
		}
		block := Request{Method: 21, Op: op, Object: root, Expected: 7, Data: Token{9, 5}, Bytes: 24}
		call(t, next, a, block)
		x.data[0]++
		reject(t, next, a, block)
		x.data[0]--
		call(t, next, a, block)
		x.blocked = true
		if old.Stop(op) != ErrAgain || old.Serving(7) {
			t.Fatal("old not stopped")
		}
		x.blocked = false
		ok(t, old.Stop(op))
		final := Request{Method: 22, Op: op, Object: root, Expected: 7, Count: 1, Total: 24, Digest: sha256.Sum256(x.data)}
		state := call(t, next, a, final)
		ok(t, old.TargetPrepared(b, final, state))
		if _, err = old.Decide(op, Commit); err != ErrAgain {
			t.Fatal(err)
		}
		seal := Request{Method: 30, Op: op, Object: vol, Expected: 40, Mount: root, MountGen: 7, Next: b}
		ticket, err := disk.Begin(session)
		ok(t, err)
		if call(t, disk, a, seal).Phase != Draining {
			t.Fatal("did not wait for old command")
		}
		if _, err = disk.Begin(session); err == nil {
			t.Fatal("new admission after 30")
		}
		ok(t, disk.Finish(ticket))
		dev.busy = true
		reject(t, disk, a, seal)
		dev.busy = false
		if call(t, disk, a, seal).Phase != NoWriter || call(t, disk, a, seal).Generation != 41 || dev.flushed != 1 {
			t.Fatal("wrong no writer")
		}
		disk, err = OpenVolume(e3.local(), session, dev)
		ok(t, err)
		grant := Request{Method: 31, Op: op, Object: vol, Expected: 41, Mount: root, MountGen: 8}
		reject(t, disk, b, grant)
		x.external = Draining
		e1.fail, e1.after = true, after
		if _, err = old.Decide(op, Commit); err != ErrDisk {
			t.Fatal("ambiguous commit answered")
		}
		if _, err = old.Decide(op, Abort); err != ErrDisk {
			t.Fatal("after disk error")
		}
		e1.fail = false
		old, err = OpenOwner(e1.local(), root, a, 7, x)
		ok(t, err)
		if old.Serving(7) {
			t.Fatal("resumed old owner")
		}
		decision, err := old.Decide(op, Commit)
		ok(t, err)
		if _, err = old.Decide(op, Abort); err == nil {
			t.Fatal("rollback")
		}
		next, err = OpenOwner(e2.local(), root, a, 7, x)
		ok(t, err)
		call(t, next, a, decision)
		if next.Serving(8) {
			t.Fatal("not activated")
		}
		reject(t, disk, b, decision)
		call(t, disk, a, decision)
		e3.expired = true
		reject(t, disk, b, grant)
		e3.expired = false
		if call(t, disk, b, grant).Generation != 42 || call(t, disk, b, grant).Generation != 42 {
			t.Fatal("duplicate grant")
		}
		disk, err = OpenVolume(e3.local(), session, dev)
		ok(t, err)
		if _, err = disk.Begin(session); err == nil {
			t.Fatal("stale writer")
		}
		live, err := disk.Current()
		ok(t, err)
		if live.MountGen != 8 || live.Generation != 42 || live.Writer != b || dev.recovered != 2 {
			t.Fatal("wrong current writer")
		}
		ticket, err = disk.Begin(live)
		ok(t, err)
		ok(t, disk.Finish(ticket))
		x.external = Active
		e2.expired = true
		if _, err = next.Activate(op); err == nil {
			t.Fatal("no majority")
		}
		e2.expired = false
		_, err = next.Activate(op)
		ok(t, err)
		if !next.Serving(8) || old.Serving(7) {
			t.Fatal("owner conflict")
		}
		done := Request{Method: 24, Op: op, Object: root, Expected: 7, NewGen: 8, Digest: final.Digest}
		reject(t, old, b, done)
		x.external = Settled
		if call(t, old, b, done).Phase != Settled || call(t, old, b, done).Phase != Settled {
			t.Fatal("old not retired")
		}
	}
}

func TestVolumeAbort(t *testing.T) {
	e := env{self: c}
	dev := new(device)
	s := Session{Volume: vol, Writer: a, Mount: root, MountGen: 7, Generation: 40}
	v, err := OpenVolume(e.local(), s, dev)
	ok(t, err)
	call(t, v, a, Request{Method: 30, Op: op, Object: vol, Expected: 40, Mount: root, MountGen: 7, Next: b})
	decision := Request{Method: 23, Op: op, Object: root, Expected: 7, Transfer: Transfer{a, b, 8, "glenda.test.State@1.0.0", []Ref{vol}}, Decision: Abort}
	call(t, v, a, decision)
	decision.Decision = Commit
	reject(t, v, a, decision)
	grant := Request{Method: 31, Op: op, Object: vol, Expected: 41, Mount: root, MountGen: 7}
	reject(t, v, b, grant)
	dev.busy = true
	reject(t, v, a, grant)
	dev.busy = false
	if call(t, v, a, grant).Generation != 42 {
		t.Fatal("reused old grant")
	}
	if _, err = v.Begin(s); err == nil {
		t.Fatal("stale old session")
	}
}
