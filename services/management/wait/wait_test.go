package wait

import (
	"bytes"
	"crypto/sha256"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"slices"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func ref(n uint64) Ref { return Ref{ID: m.ID{Issuer: 1, Serial: n}} }
func op(n uint64) Op   { return Op{Epoch: 1, Serial: n} }

var a = Peer{Node: 1, Boot: 5}
var b = Peer{Node: 2, Boot: 6}
var session = Session{ref(1), 1}

func port(capacity int) *Port { p, _ := NewPort(ref(2), session, capacity); return p }
func check(t testing.TB, e error) {
	t.Helper()
	if e != nil {
		t.Fatal(e)
	}
}

type submission struct {
	proto  Protocol
	method uint16
	body   []byte
	g      Grant
}

func build(proto Protocol, method uint16, id uint64, in []byte, out int) submission {
	n := 64
	if proto == Ready {
		n = 56
		if method == 3 {
			n = 60
		}
	}
	b := make([]byte, n)
	area := make([]byte, 96+len(in)+out)
	le.PutUint64(b, 8)
	le.PutUint64(b[8:], 1)
	le.PutUint64(b[16:], id)
	le.PutUint64(b[24:], 10)
	le.PutUint64(b[32:], 12)
	le.PutUint32(b[48:], uint32(len(area)))
	le.PutUint32(area[24:], uint32(len(in)))
	le.PutUint32(area[28:], uint32(out))
	copy(area[96:], in)
	return submission{proto, method, b, Grant{Route: Route{ref(id + 50), a, 1, 1}, Area: Region{ref(id + 100), 0, 1, area}, Check: func(Command) error { return nil }, Drain: func() error { return nil }}}
}
func (s submission) submit(t testing.TB, p *Port) *Ticket {
	t.Helper()
	v, new, e := p.Submit(s.proto, s.method, s.body, s.g, 10)
	if e != nil || !new {
		t.Fatal(new, e)
	}
	return v
}
func (s submission) value() int64  { return int64(le.Uint64(s.g.Area.Bytes[64:])) }
func (s submission) errno() uint32 { return le.Uint32(s.g.Area.Bytes[72:]) }
func (s submission) output() []byte {
	v := s.g.Area.Bytes
	start := 96 + le.Uint32(v[24:])
	return v[start : start+le.Uint32(v[88:])]
}
func (s submission) relative(n uint64) {
	le.PutUint32(s.g.Area.Bytes[4:], 1)
	le.PutUint64(s.g.Area.Bytes[8:], n)
}
func encode(t testing.TB, kind uint16, entry any) {
	t.Helper()
	_, e := (m.Record{Kind: kind, Owner: ref(99), Generation: 1, Parts: 1, Cut: 1, Entries: []any{entry}}).MarshalBinary()
	check(t, e)
}
func TestInputAndReservation(t *testing.T) {
	p := port(1)
	s := build(Word, 1, 1, nil, 0)
	for _, off := range []int{0, 8, 16, 24, 32} {
		body := bytes.Clone(s.body)
		le.PutUint64(body[off:], 0)
		if _, _, e := p.Submit(Word, 1, body, s.g, 10); e != Invalid {
			t.Fatal(off, e)
		}
	}
	if _, e := Decode(Word, 1, s.body[:63], s.g.Area.Bytes); e != Invalid {
		t.Fatal(e)
	}
	s.g.Check = func(Command) error { return Denied }
	if _, _, e := p.Submit(Word, 1, s.body, s.g, 10); e != Denied {
		t.Fatal(e)
	}
	s.g.Check = func(Command) error { return nil }
	x := s.submit(t, p)
	if v, new, e := p.Submit(Word, 1, s.body, s.g, 30); v != x || new || e != nil {
		t.Fatal(e)
	}
	s.body[60] = 1
	if _, _, e := p.Submit(Word, 1, s.body, s.g, 30); e != Conflict {
		t.Fatal(e)
	}
	s.body[16] = 2
	if _, _, e := p.Submit(Word, 1, s.body, s.g, 30); e != Full {
		t.Fatal(e)
	}
	if _, _, e := p.Take(session, op(90), 2); e != control.ErrAgain {
		t.Fatal(e)
	}
}
func mapping(load func(offset, version uint64) (uint32, error)) Mapping {
	return Mapping{Mapping: ref(12), Backing: ref(13), Start: 4096, Length: 4096, Version: 3, OwnerGeneration: 1, Authorized: true, Coherent: true, Load32: load}
}
func word(method uint16, id uint64, addr uint64, v uint32) submission {
	s := build(Word, method, id, nil, 0)
	le.PutUint64(s.body[52:], addr)
	le.PutUint32(s.body[60:], v)
	return s
}
func TestNoLostWake(t *testing.T) {
	for i := range 500 {
		q := m.NewWordQueues(4)
		p := port(2)
		var value atomic.Uint32
		value.Store(1)
		mapping := mapping(func(offset, v uint64) (uint32, error) {
			if v != 3 || offset != 0 {
				t.Error(offset, v)
			}
			return value.Load(), nil
		})
		other := mapping
		other.Start += 4096
		other.Mapping = ref(44)
		for _, private := range []bool{false, true} {
			first, _ := mapping.Key(4096, private)
			second, _ := other.Key(8192, private)
			if (first == second) == private {
				t.Fatal("alias")
			}
		}
		s, r := word(1, 1, 4096, 1), word(2, 2, 8192, 1)
		x, y := s.submit(t, p), r.submit(t, p)
		var wg sync.WaitGroup
		wg.Go(func() {
			e := x.WordStep(q, ref(1), 1, mapping, 11, m.Pending)
			if e != nil && e != control.ErrAgain {
				t.Error(e)
			}
		})
		wg.Go(func() {
			value.Store(0)
			e := y.WordStep(q, ref(2), 1, other, 11, m.Pending)
			if e != nil && e != control.ErrAgain {
				t.Error(e)
			}
		})
		wg.Wait()
		check(t, y.WordStep(q, ref(2), 1, other, 11, m.Pending))
		check(t, x.WordStep(q, ref(1), 1, mapping, 11, m.Pending))
		if !(s.errno() == 11 && r.value() == 0 || s.errno() == 0 && r.value() == 1) {
			t.Fatal(i, s.errno(), r.value())
		}
	}
}

type driver struct {
	machine *m.Machine
	lost    [2]bool
	last    m.Request
	list    []byte
}

func (d *driver) Invoke(q m.Request, data []byte) error {
	d.last = q
	d.list = data
	_, e := d.machine.Apply(a, q, data)
	if e != nil {
		return e
	}
	i := q.Method - 72
	if !d.lost[i] {
		d.lost[i] = true
		return control.ErrAgain
	}
	return nil
}
func (*driver) Seal(_ Op, data []byte) (m.Block, error) {
	return m.Block{Token: m.Token{Slot: 1, Generation: 1}, Bytes: uint64(len(data)), Digest: sha256.Sum256(data)}, nil
}
func TestPairDecisionLoss(t *testing.T) {
	q := m.NewWordQueues(16)
	count := 0
	x := mapping(func(uint64, uint64) (uint32, error) { count++; return 1, nil })
	y := x
	y.Backing = ref(90)
	y.Start = 8192
	allow := func(p Peer, v m.Request) bool { return p == a && v.Object == x.Backing }
	machine, e := m.NewMachine(m.Options{Family: m.WaitFamily, Self: a, Owner: a, Coordinator: a, Root: x.Backing, Generation: 1, Participants: []Peer{a, b}, Hooks: m.Hooks{Authorize: allow, Admit: allow, Proof: allow, HoldPair: func(op Op, v m.PreparePair) error { return q.HoldPair(op, v, 1) }, ApplyPair: q.ApplyPair}})
	check(t, e)
	d := &driver{machine: machine}
	p := port(10)
	var waiters []*Ticket
	for i := uint64(1); i <= 3; i++ {
		w := word(1, i, 4096, 1)
		w.relative(10)
		v := w.submit(t, p)
		if e := v.WordStep(q, ref(i), 1, x, 10, m.Pending); e != control.ErrAgain {
			t.Fatal(e)
		}
		waiters = append(waiters, v)
		snapshot, _, e := v.Snapshot(13)
		check(t, e)
		encode(t, 9, snapshot)
		next, e := Budget(snapshot, 2, nil)
		check(t, e)
		if next.Time != 5 {
			t.Fatal(next)
		}
	}
	input := le.AppendUint32(le.AppendUint32(le.AppendUint64(nil, 8192), 2), 1)
	s := build(Word, 3, 4, input, 0)
	le.PutUint32(s.g.Area.Bytes, Compare)
	le.PutUint64(s.body[52:], 4096)
	le.PutUint32(s.body[60:], 1)
	r := s.submit(t, p)
	if e = r.Requeue(q, op(20), x, y, d); e != control.ErrAgain {
		t.Fatal(e)
	}
	if e = waiters[1].WordStep(q, ref(2), 1, x, 14, m.Cancelled); e != control.ErrAgain {
		t.Fatal(e)
	}
	if e = waiters[2].WordStep(q, ref(3), 1, x, 21, m.Pending); e != control.ErrAgain {
		t.Fatal(e)
	}
	if e = r.Requeue(q, op(20), x, y, d); e != control.ErrAgain {
		t.Fatal(e)
	}
	check(t, r.Requeue(q, op(20), x, y, d))
	decision := d.last.Body.(m.DecidePair)
	list, e := decision.ParseList(d.list)
	check(t, e)
	check(t, q.ApplyPair(op(20), decision, list))
	decision.List.Digest[0] ^= 1
	if q.ApplyPair(op(20), decision, list) == nil {
		t.Fatal("accepted changed list")
	}
	if s.value() != 3 || count != 4 {
		t.Fatal(s.value(), count)
	}
	for i, v := range waiters {
		check(t, v.WordStep(q, ref(uint64(i+1)), 1, x, 23, m.Pending))
		ev, done := v.Query()
		if !done || ev.Outcome != []int32{0, -13, 0}[i] {
			t.Fatal(i, ev)
		}
		if i == 2 && le.Uint32(v.grant.Area.Bytes[72:]) != 110 {
			t.Fatal("timeout")
		}
	}
}
func TestReadyReuseAndEdges(t *testing.T) {
	p := port(10)
	first := uint32(0)
	fd := int32(3)
	resolve := func(n int32) (Source, error) {
		if n != fd {
			return Source{}, Stale
		}
		return Source{ref(10), 1, func() (uint32, uint64) { return first, 1 }}, nil
	}
	input := make([]byte, 24)
	for i, n := range []int32{fd, fd, -1} {
		le.PutUint32(input[i*8:], uint32(n))
		input[i*8+4] = 1
	}
	s := build(Ready, 1, 1, input, 6)
	le.PutUint32(s.body[52:], 3)
	x := s.submit(t, p)
	if e := x.ReadyStep(resolve, nil, 11, false); e != control.ErrAgain {
		t.Fatal(e)
	}
	first = In
	check(t, x.ReadyStep(func(int32) (Source, error) { panic("reopened") }, nil, 12, false))
	if s.value() != 2 || !bytes.Equal(s.output(), []byte{1, 0, 1, 0, 0, 0}) {
		t.Fatal(s.output())
	}
	snap, items, e := x.Snapshot(12)
	check(t, e)
	encode(t, 9, snap)
	for _, r := range items {
		encode(t, 12, r)
	}
	s = build(Ready, 2, 2, []byte{3, 0, 0, 0, 0, 0, 0, 0, 8, 8, 0}, 3)
	le.PutUint32(s.body[52:], 4)
	first = In | Out
	check(t, s.submit(t, p).ReadyStep(resolve, nil, 11, false))
	if s.value() != 2 || !bytes.Equal(s.output(), []byte{8, 8, 0}) {
		t.Fatal(s.output())
	}
	s.g.Area.Bytes[106] = 1
	if _, e := Decode(Ready, 2, s.body, s.g.Area.Bytes); e != Invalid {
		t.Fatal(e)
	}
	ep := NewEpoll(ref(10))
	key := Watch{ref(77), 3}
	check(t, ep.Arm(key, 10, In, ^uint64(0), true, true, 1, In))
	s = build(Ready, 3, 3, nil, 12)
	le.PutUint32(s.body[52:], 3)
	le.PutUint32(s.body[56:], 1)
	check(t, s.submit(t, p).ReadyStep(resolve, ep, 11, false))
	if s.value() != 1 || le.Uint64(s.output()[4:]) != ^uint64(0) {
		t.Fatal(s.output())
	}
	for _, row := range ep.Snapshot() {
		encode(t, 12, row)
	}
	ep, e = RestoreEpoll(ref(10), ep.Snapshot())
	check(t, e)
	check(t, ep.Notify(key, 10, 2, In))
	if _, e := ep.take(op(4), 1, false); e != control.ErrAgain {
		t.Fatal(e)
	}
	if rows, e := ep.take(op(3), 1, false); e != nil || len(rows) != 1 {
		t.Fatal(e, rows)
	}
	check(t, ep.Arm(key, 10, In, 3, true, false, 2, In))
	if _, e := ep.take(op(5), 1, false); e != nil {
		t.Fatal(e)
	}
	check(t, ep.Notify(key, 10, 2, In))
	if _, e := ep.take(op(6), 1, false); e != control.ErrAgain {
		t.Fatal(e)
	}
}

// TestRouteCost measures local 70/71 dispatch only. Cardinality affects a
// real authorization table lookup. Samples include encoding, parsing,
// policy, receipt recording and the two service hooks.
func TestRouteCost(t *testing.T) {
	if testing.Short() {
		t.Skip("measurement")
	}
	const rounds = 256
	for _, size := range []int{1, 100000} {
		handles := make(map[uint64]Ref, size)
		for i := 1; i <= size; i++ {
			handles[uint64(i)] = ref(uint64(i))
		}
		for _, pending := range []bool{false, true} {
			for _, cold := range []bool{false, true} {
				p := port(1)
				s := word(1, 1, 4096, 1)
				x := s.submit(t, p)
				q := m.NewWordQueues(2)
				e := x.WordStep(q, ref(77), 1, mapping(func(uint64, uint64) (uint32, error) {
					if pending {
						return 1, nil
					}
					return 0, nil
				}), 11, m.Pending)
				if pending && e != control.ErrAgain || !pending && e != nil {
					t.Fatal(e)
				}
				root := ref(60)
				from, to := a, b
				allow := func(actor Peer, r m.Request) bool { return actor == a && root == r.Object }
				hooks := m.Hooks{Hold: x.Hold, Route: x.Route, Authorize: allow, Admit: allow, Proof: func(p Peer, r m.Request) bool {
					if r.Method == 70 {
						return allow(p, r)
					}
					v := r.Body.(m.RouteWait)
					return allow(p, r) && v.ThreadOp == ref(900+r.Op.Serial).ID
				}}
				options := m.Options{Family: m.WaitFamily, Self: a, Owner: a, Coordinator: a, Root: root, Generation: 1, Hooks: hooks}
				machine, e := m.NewMachine(options)
				check(t, e)
				var samples []int64
				for i := uint64(1); i <= rounds; i++ {
					hold := m.Request{Method: 70, Object: root, Expected: i, Op: op(4 + i), Body: m.HoldWait{Thread: s.g.Route.Thread, Operation: op(1), From: from, To: to, RunGen: i}}
					route := m.Request{Method: 71, Object: root, Expected: i, Op: hold.Op, Body: m.RouteWait{Choice: m.Choice{Decision: control.Commit}, ThreadOp: ref(900 + hold.Op.Serial).ID, RunGen: i + 1}}
					start := time.Now()
					if cold {
						options.Generation = i
						options.Owner = from
						machine, e = m.NewMachine(options)
						if e != nil {
							t.Fatal(e)
						}
					}
					if handles[1] != ref(1) {
						t.Fatal("unauthorized")
					}
					total := 0
					for _, v := range []m.Request{hold, route} {
						body, e := v.MarshalBinary()
						if e != nil {
							t.Fatal(e)
						}
						cmd, e := m.ParseRequest(v.Method, v.Op, body)
						if e != nil {
							t.Fatal(e)
						}
						state, e := machine.Apply(a, cmd, nil)
						if e != nil {
							t.Fatal(e)
						}
						_, e = control.ParseStateFor(m.WaitFamily, state.Bytes())
						if e != nil {
							t.Fatal(e)
						}
						total += 60 + len(body) + 100
					}
					elapsed := time.Since(start).Nanoseconds()
					if total != 496 {
						t.Fatal(total)
					}
					samples = append(samples, elapsed)
					from, to = to, from
				}
				slices.Sort(samples)
				t.Logf("local wait route handles=%d pending=%t fresh_machine=%t n=%d p50_ns=%d p99_ns=%d control_messages=4 encoded_bytes=496 network_bytes=0 mutable_pages_copied=0", size, pending, cold, len(samples), samples[128], samples[253])
			}
		}
	}
}

func TestRemoteWakeCannotBecomeLocal(t *testing.T) {
	a := Mapping{Mapping: ref(2), Backing: ref(3), Start: 4096, Length: 4096, Version: 1, OwnerGeneration: 1, Coherent: true, Authorized: true}
	k, e := a.Key(4100, false)
	check(t, e)
	v := &Ticket{c: Command{Protocol: Word, Method: 2, Operation: op(1), Address: 4100, Argument: 1}, work: remoteWake{key: k, owner: 1}}
	if e := v.WordStep(m.NewWordQueues(2), ref(1), 1, a, 0, m.Pending); e != Conflict || v.done {
		t.Fatal(e, v.done)
	}
}
