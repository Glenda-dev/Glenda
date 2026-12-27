package nginx

import (
	"bytes"
	"context"
	"encoding/binary"
	"errors"
	"io/fs"
	"testing"
	"testing/fstest"
	"time"

	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"glenda/services/network/network/stream"
	"glenda/services/network/portal"
)

// The requester on A and the authority on B are connected by the two
// authenticated Portal lanes established in TestBridge.
func testReceipts(t *testing.T, ctx context.Context, a *Service) {
	t.Helper()
	request := func(h uint64, method uint32, id, off uint64, n uint32) (answer, error) {
		return a.call(ctx, operation{identity: identity{3, 5, h}, method: method, arg: [7]uint64{workerEpoch, id, 1, 0, 87, off}, limit: n})
	}
	checked := func(h uint64, method uint32, id, off, code, value uint64) {
		t.Helper()
		v, e := request(h, method, id, off, 0)
		if e != nil || v.code != code || v.value != value {
			t.Fatalf("method=%d id=%d result=%v err=%v", method, id, v, e)
		}
	}
	const port = portBase + 5
	checked(wordHandle, 1, 500, 0x40, 0, 0)
	checked(wordHandle, 1, 500, 0x40, 0, 0)
	if _, e := request(wordHandle, 1, 500, 0x44, 0); e == nil {
		t.Fatal("same operation accepted changed word")
	}
	checked(wordHandle, 1, 501, 0x40, 7, 0)
	checked(port, 7, 500, 0, 0, 2)
	checked(port, 6, 700, 0, 3, 0)
	checked(port, 6, 500, 0, 0, 0)
	checked(port, 6, 500, 0, 0, 0)
	checked(port, 7, 500, 0, 0, 3)
	claim := func(op, wait uint64) uint64 {
		v, e := request(port, 1, op, 0, 64)
		if e != nil || v.code != 0 || len(v.out) != 64 || le.Uint64(v.out[24:]) != wait || int32(le.Uint32(v.out[44:])) != -13 {
			t.Fatal("cancel receipt", v, e)
		}
		return le.Uint64(v.out)
	}
	first := claim(506, 500)
	ack := func(id uint64) {
		v, e := a.call(ctx, operation{identity: identity{3, 5, port}, method: 3, arg: [7]uint64{id}})
		if e != nil || v.code != 0 {
			t.Fatal("ack", v, e)
		}
	}
	ack(first)
	checked(port, 7, 500, 0, 0, 4)
	checked(wordHandle, 1, 502, 0x40, 0, 0)
	ack(first) // replay after a new wait has already reserved the slot
	checked(port, 7, 502, 0, 0, 2)
	checked(port, 6, 502, 0, 0, 0)
	second := claim(507, 502)
	if second == first {
		t.Fatal("claim reused")
	}
	ack(first)
	ack(second)

	// A supplies a local 0407 deadline. B has no clock hook. A deadline
	// met during polling cannot cancel the original Word operation.
	var tick uint64
	a.cfg.Monotonic = func() (uint64, bool) { tick++; return tick, true }
	defer func() { a.cfg.Monotonic = nil }()
	timed := func(id, deadline, code uint64) []byte {
		t.Helper()
		var payload []byte
		for _, v := range []uint64{port, workerEpoch, id, 0, deadline, 48} {
			payload = le.AppendUint64(payload, v)
		}
		r, e := a.Handle(ctx, Request{Ticket: id, PID: 3, TID: 5, Handle: port, Method: 1, Payload: payload}, waitPages(nil))
		if e != nil || r.Business != code || code != 0 && len(r.Payload) > 0 {
			t.Fatalf("remote Take expected %d got %+v %v", code, r, e)
		}
		return r.Payload
	}
	checked(wordHandle, 1, 508, 0x40, 0, 0)
	timed(509, 2, 8)
	checked(port, 7, 508, 0, 0, 2)
	checked(port, 6, 508, 0, 0, 0)
	timed(509, 2, 8)
	timed(509, 3, 10)
	batch := timed(510, 3, 0)
	if len(batch) != 64 || le.Uint64(batch[24:]) != 508 || int32(le.Uint32(batch[44:])) != -13 ||
		string(batch) != string(timed(510, 3, 0)) {
		t.Fatal("remote deadline changed claim")
	}
	ack(le.Uint64(batch))
	if _, e := a.call(ctx, operation{identity: identity{2, 5, wordHandle}, method: 1, arg: [7]uint64{workerEpoch, 503, 1, 0, 87, 0x40}}); e == nil {
		t.Fatal("wrong process admitted")
	}
}

type readLog struct {
	*bytes.Reader
	read int
}

func (r *readLog) Read(p []byte) (int, error) { n, e := r.Reader.Read(p); r.read += n; return n, e }
func (r *readLog) Stat() (fs.FileInfo, error) { return nil, errors.ErrUnsupported }
func (r *readLog) Close() error               { return nil }

type progressStream struct {
	Streams
	calls int
	wire  bytes.Buffer
}

func (s *progressStream) TrySend(_ context.Context, _ uint64, b []byte) (int, error) {
	s.calls++
	switch s.calls {
	case 1:
		return s.wire.Write(b[:7])
	case 2:
		return 0, stream.ErrAgain
	case 4:
		return 0, portal.RemoteError(-20)
	default:
		return s.wire.Write(b)
	}
}
func TestPartialTransferAndUnknown(t *testing.T) {
	cfg := Config{Local: 2, Admit: func() bool { return true }, Log: t.Logf, Peer: func(peer uint64) uint64 { return peer + 10 }, Master: 2, Worker: 3, Machine: 62}
	s, e := New(cfg)
	if e != nil {
		t.Fatal(e)
	}
	tcp := &progressStream{}
	if e = s.Provide(fstest.MapFS{}, tcp); e != nil {
		t.Fatal(e)
	}
	a := &s.authority
	a.evacuating = true
	src := []byte("abcdefghijklmnopqrstuvwxyz")
	fileData := &readLog{Reader: bytes.NewReader(src)}
	d := &descriptor{kind: file, handle: fileData}
	f := a.install(d).value
	socket := &descriptor{kind: conn, id: 7}
	out := a.install(socket).value
	a.onAccept(socket)
	op := operation{identity: identity{3, 4, Files}, method: 12, sender: 1, arg: [7]uint64{f, out, 0, 0, 20}}
	run := func(prefix, code uint64) {
		t.Helper()
		r := a.execute(t.Context(), op)
		if r.value != prefix || r.code != code || d.offset != int64(tcp.wire.Len()) || !bytes.Equal(tcp.wire.Bytes(), src[:d.offset]) {
			t.Fatal("wrong prefix", r, d.offset)
		}
	}
	run(7, 0)
	run(0, 11)
	run(13, 0)
	if fileData.read != 20 {
		t.Fatal("short send re-read bytes", fileData.read)
	}
	socket.frozen = true
	run(0, 11)
	if fileData.read != 20 || tcp.calls != 3 {
		t.Fatal("access during drain")
	}
	socket.frozen = false
	run(0, 5)
	run(0, 5)
	if !a.uncertain.Load() || tcp.calls != 4 {
		t.Fatal("unknown external write retried")
	}
	x := Movement{s: s}
	x.finished.Store(true)
	if e = x.CloseGate(control.Peer{Node: 1, Boot: 11}, 11); e != nil {
		t.Fatal(e)
	}
	if _, block, e := x.Inventory(control.Peer{Node: 1, Boot: 11}, 11); e != nil || len(block) == 0 {
		t.Fatal("uncertain write did not veto retirement")
	}
	if !errors.Is(a.release(), control.ErrDenied) {
		t.Fatal("uncertain connection released")
	}
}

// Cut the dispatcher between saving the extracted epoll event and
// delivering the old carrier's result. The target must resume this batch.
func interruptReady(t *testing.T, ctx context.Context, a, b *Service, ep uint64, mem waitPages) func() {
	t.Helper()
	req := operation{identity: identity{3, 3, readyHandle}, method: 3, arg: [7]uint64{workerEpoch, 801, 0, 0, 1, ep}}
	r, e := a.call(ctx, req)
	if e != nil || r.code != 0 {
		t.Fatal("ready registration", r, e)
	}
	query := operation{identity: identity{3, 3, portBase + 3}, method: 7, arg: [7]uint64{workerEpoch, 801}}
	r, e = a.call(ctx, query)
	if e != nil || r.value != 3 {
		t.Fatal("ready receipt", r, e)
	}
	p := b.authority.waits.ports[3]
	op := portal.Op{Epoch: workerEpoch, Serial: 802}
	take := operation{identity: query.identity, method: 1, arg: [7]uint64{op.Epoch, op.Serial}, limit: 64, sender: 2}
	id, items, e := p.port.Take(p.session, m.Op{Epoch: op.Epoch, Serial: op.Serial}, 1)
	if e != nil || len(items) != 1 || items[0].Operation.Serial != 801 {
		t.Fatal("ready extraction", items, e)
	}
	if _, e = p.port.Save(p.session, id, 0); e != nil {
		t.Fatal("save", e)
	}
	old := p.route
	return func() {
		if e := p.ticket.Dispatch(old, func(m.Event) error { t.Fatal("old dispatcher reached callback"); return nil }); e == nil {
			t.Fatal("retired carrier dispatched")
		}
		r := b.authority.execute(ctx, take)
		if r.code != 0 || len(r.out) != 64 || le.Uint64(r.out) != id || le.Uint64(r.out[24:]) != 801 {
			t.Fatal("lost epoll batch", r)
		}
		next := b.authority.execute(ctx, take)
		if !bytes.Equal(next.out, r.out) || le.Uint64(mem[2*4096+100:]) != 0x44112233 {
			t.Fatal("different event on receipt replay")
		}
		// A late ACK must not refer to a newer registration.
		ack := operation{identity: query.identity, method: 3, arg: [7]uint64{id}, sender: 2}
		if b.authority.execute(ctx, ack).code != 0 || b.authority.execute(ctx, ack).code != 0 {
			t.Fatal("ack failed")
		}
	}
}

// Require two separate authenticated requests inside one file operation.
// A repeated RPC ID and a query from a different actor cannot release it.
func testObservation(t *testing.T, ctx context.Context, a, b *Service, fd uint64) {
	t.Helper()
	q := operation{identity: identity{3, 3, wordHandle}, method: 1, arg: [7]uint64{workerEpoch, 900, 1, 0, 87, 0x80}}
	if r, e := a.call(ctx, q); e != nil || r.code != 0 {
		t.Fatal("word", r, e)
	}
	result := make(chan answer, 1)
	go func() {
		result <- b.authority.execute(ctx, operation{identity: identity{3, 4, Files}, sender: 2, method: 9, arg: [7]uint64{fd, 12}, limit: 1})
	}()
	o := &b.authority.overlap
	for {
		o.mu.Lock()
		ok := o.started
		o.mu.Unlock()
		if ok {
			break
		}
		if e := delay(ctx, time.Millisecond); e != nil {
			t.Fatal(e)
		}
	}
	q.h, q.method = portBase+3, 7
	query := func() {
		r, e := a.call(ctx, q)
		if e != nil || r.value != 2 {
			t.Fatal("query", r, e)
		}
	}
	query()
	o.mu.Lock()
	q.op = o.first
	o.mu.Unlock()
	q.sender = 1
	b.authority.observeQuery(q)
	q.tid = 5
	q.op.Serial++
	b.authority.observeQuery(q)
	o.mu.Lock()
	blocked := o.active != nil
	o.mu.Unlock()
	if !blocked {
		t.Fatal("stale or unrelated request released barrier")
	}
	q.tid = 3
	query()
	if r := <-result; r.value != 1 || len(r.out) != 1 || r.out[0] != 12 {
		t.Fatal("file operation lost", r)
	}
	q.method = 6
	if r, e := a.call(ctx, q); e != nil || r.code != 0 {
		t.Fatal("cancel", r, e)
	}
	q.method, q.arg[1], q.limit = 1, 901, 64
	v, e := a.call(ctx, q)
	if e != nil || len(v.out) != 64 {
		t.Fatal("take", v, e)
	}
	q.method, q.arg[0], q.limit = 3, le.Uint64(v.out), 0
	if r, e := a.call(ctx, q); e != nil || r.code != 0 {
		t.Fatal("ack", r, e)
	}
}

func TestFactoryIdentity(t *testing.T) {
	ctx := context.Background()
	s, e := New(Config{Local: 2, Master: 2, Worker: 3, Machine: 62, Peer: func(id uint64) uint64 { return id + 10 }, Admit: func() bool { return true }, WaitResult: func(uint64, uint64, []byte) error { return nil }, LoadWord: func(uint64) (uint32, error) { return 0, nil }})
	if e != nil {
		t.Fatal(e)
	}
	check := func(tid, epoch, op uint64, n int, code, value uint64) {
		t.Helper()
		b, _ := binary.Append(nil, le, [4]uint64{factoryHandle, epoch, op, 1})
		got, e := s.Handle(ctx, Request{Ticket: 18, PID: 3, TID: tid, Handle: factoryHandle, Method: 1, Payload: b[:n]}, nil)
		if e != nil || got.Business != code || got.Value != value {
			t.Fatal(got, e)
		}
	}
	check(3, workerEpoch, 33, 12, 1, 0)
	check(3, workerEpoch+1, 33, 28, 1, 0)
	check(3, workerEpoch, 0, 28, 1, 0)
	check(3, workerEpoch, 33, 28, 0, portBase+3)
	check(3, workerEpoch, 33, 28, 0, portBase+3)
	check(4, workerEpoch, 33, 28, 10, 0)
	check(3, workerEpoch, 34, 28, 10, 0)
	check(6, workerEpoch, 35, 28, denied, 0)
}

// The backing reader can stop after making progress. POSIX reports that
// prefix, leaving the original shared file position untouched for F9.
type interruptedRead struct {
	*readLog
	budget int
}

func (r *interruptedRead) Read(p []byte) (int, error) {
	if r.budget < 0 {
		return r.readLog.Read(p)
	}
	n, _ := r.readLog.Read(p[:min(r.budget, len(p))])
	r.budget = 0
	return n, errors.New("backing interrupted")
}

func TestReadPrefixAndIndependentOffset(t *testing.T) {
	cfg := Config{Local: 2, Admit: func() bool { return true }, Log: t.Logf, Peer: func(peer uint64) uint64 { return peer + 10 }, Master: 2, Worker: 3, Machine: 62}
	s, err := New(cfg)
	if err != nil {
		t.Fatal(err)
	}
	if err = s.Provide(fstest.MapFS{}, &fakeStream{}); err != nil {
		t.Fatal(err)
	}
	a := &s.authority
	src := []byte("abcdefghijklmnopqrstuvwxyz")
	f := &interruptedRead{&readLog{Reader: bytes.NewReader(src)}, 5}
	d := &descriptor{kind: file, handle: f, offset: 1}
	fd := a.install(d).value
	q := operation{identity: identity{3, 4, Files}, method: 9, sender: 2, arg: [7]uint64{fd, 9}, limit: 12}
	verify := func(prefix []byte, code, offset uint64) {
		t.Helper()
		r := a.execute(t.Context(), q)
		if r.code != code || r.value != uint64(len(prefix)) || !bytes.Equal(r.out, prefix) || d.offset != int64(offset) {
			t.Fatal("position or prefix", r, d.offset)
		}
	}
	verify(src[9:14], 0, 1)
	q.arg[1], q.limit = 14, 7
	verify(nil, 5, 1)
	f.budget = -1
	verify(src[14:21], 0, 1)
	if f.read != 12 {
		t.Fatalf("reread accepted prefix, bytes=%d", f.read)
	}
	q.method, q.arg[1], q.limit = 1, 0, 3
	verify(src[1:4], 0, 4)
}

func TestLibcWaitDeadlineVetoesDrain(t *testing.T) {
	s, err := New(Config{Local: 2, Machine: 62, Master: 2, Worker: 3, Admit: func() bool { return true }, Log: t.Logf})
	if err != nil {
		t.Fatal(err)
	}
	a := &s.authority
	a.evacuating = true
	d := &descriptor{kind: conn, id: 1, sent: initialCredit}
	a.install(d)
	a.onAccept(d)
	a.pressure.second = 2
	x := &Movement{s: s, mode: 12}
	x.ready.Store(true)
	ctx, cancel := context.WithTimeout(t.Context(), time.Millisecond)
	defer cancel()
	if e := x.WatchLibc(ctx); !errors.Is(e, context.DeadlineExceeded) || d.frozen || x.draining.Load() {
		t.Fatalf("switched before both wait registrations: %v", e)
	}
}
