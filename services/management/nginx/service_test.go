package nginx

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"errors"
	"github.com/diskfs/go-diskfs/filesystem/ext4"
	m "glenda/services/management/control/migration"
	"glenda/services/network/portal"
	"io/fs"
	"math/big"
	"net"
	"sync/atomic"
	"testing"
	"testing/fstest"
	"time"
)

type testNetwork struct{ a *portal.Association }

func (n testNetwork) Association(to uint64) *portal.Association {
	if n.a == nil || n.a.Peer().Node != to {
		return nil
	}
	return n.a
}

type fakeStream struct {
	Streams
	sent bytes.Buffer
}

func (s *fakeStream) TrySend(ctx context.Context, id uint64, b []byte) (int, error) {
	return s.Send(ctx, id, b)
}
func (s *fakeStream) Send(_ context.Context, id uint64, b []byte) (int, error) {
	if id != 12 {
		return 0, portal.ErrDenied
	}
	return s.sent.Write(b[:min(37, len(b))])
}

type image struct{ fstest.MapFS }
type info struct{ fs.FileInfo }

func (i info) Sys() any { return &ext4.StatT{Ino: 83, Nlink: 1} }
func (im image) Stat(name string) (fs.FileInfo, error) {
	v, e := im.MapFS.Stat(name)
	if e != nil {
		return nil, e
	}
	return info{v}, nil
}
func TestBridge(t *testing.T) {
	testBridge(t, false, false)
}
func TestInterruptedBridge(t *testing.T) {
	testBridge(t, true, false)
}
func testBridge(t *testing.T, interrupt, shared bool) {
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	valid := func() bool { return true }
	var word atomic.Uint32
	word.Store(87)
	a, err := New(Config{Local: 1, ReplayMaps: shared, LoadWord: func(uint64) (uint32, error) { return 0, portal.ErrDenied }, Peer: func(n uint64) uint64 { return n + 10 }, Master: 2, Worker: 3, Machine: 62, Admit: valid})
	if err != nil {
		t.Fatal(err)
	}
	pages := make(waitPages, 64*4096)
	b, err := New(Config{Local: 2, ReplayMaps: shared, Peer: func(n uint64) uint64 { return n + 10 }, WaitResult: func(id, off uint64, b []byte) error { copy(pages[(id-1)*4096+off:], b); return nil }, Master: 2, Worker: 3, Machine: 62, Admit: valid, LoadWord: func(k uint64) (uint32, error) { return word.Load(), nil }})
	if err != nil {
		t.Fatal(err)
	}
	data := make([]byte, maximum)
	for i := range data {
		data[i] = byte(i % 251)
	}
	tcp := new(fakeStream)
	if err = b.Provide(image{fstest.MapFS{"html/data": {Data: data}}}, tcp); err != nil {
		t.Fatal(err)
	}
	var certs [3]tls.Certificate
	roots := x509.NewCertPool()
	for n := 1; n <= 2; n++ {
		pub, priv, err := ed25519.GenerateKey(rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		cert := &x509.Certificate{SerialNumber: big.NewInt(int64(n)), DNSNames: []string{"native.test"}, NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(time.Hour)}
		der, err := x509.CreateCertificate(rand.Reader, cert, cert, pub, priv)
		if err != nil {
			t.Fatal(err)
		}
		leaf, err := x509.ParseCertificate(der)
		if err != nil {
			t.Fatal(err)
		}
		roots.AddCert(leaf)
		certs[n] = tls.Certificate{Certificate: [][]byte{der}, PrivateKey: priv, Leaf: leaf}
	}
	pa, pb := &webStub{source: true}, &webStub{}
	movements := map[*Service]*Movement{}
	for svc, platform := range map[*Service]*webStub{a: pa, b: pb} {
		mv, e := svc.Movement([16]byte{1}, 12, platform.setup)
		if e != nil {
			t.Fatal(e)
		}
		if shared {
			svc.cfg.Log = t.Logf
			svc.authority.cfg.Log = t.Logf
			platform.shared = true
			if err := mv.EnableSharedWords(); err != nil {
				t.Fatal(err)
			}
		}
		if interrupt {
			if err := mv.InterruptReceipts(); err != nil {
				t.Fatal(err)
			}
		}
		movements[svc] = mv
	}
	cfg := func(e *Service, n, m uint64) portal.Config {
		c := e.Configure(portal.Config{Self: portal.Peer{Node: n, Boot: n + 10}, Remote: portal.Peer{Node: m, Boot: m + 10}, Mode: portal.Normal, ServerName: "native.test", Certificate: certs[n], Roots: roots, Verify: func(p portal.Peer, chain []*x509.Certificate) error {
			if p.Node != m || !chain[0].Equal(certs[m].Leaf) {
				return errors.New("unexpected peer")
			}
			return nil
		}})
		return movements[e].Configure(c)
	}
	c, d := net.Pipe()
	x, y := net.Pipe()
	done := make(chan struct{})
	var la *portal.Association
	go func() {
		defer close(done)
		la, err = portal.Open(ctx, cfg(a, 1, 2), c, func(context.Context) (net.Conn, error) { return x, nil })
	}()
	lb, e := portal.Open(ctx, cfg(b, 2, 1), d, func(context.Context) (net.Conn, error) { return y, nil })
	<-done
	if e != nil || err != nil {
		t.Fatal(e, err)
	}
	defer la.Close()
	defer lb.Close()
	a.Attach(testNetwork{la})
	b.Attach(testNetwork{lb})
	if e := a.Ready(ctx); e != nil {
		t.Fatal(e)
	}
	// A bound call before a switch and a local call after it must share
	// exactly one origin. Move it well away from the test host's uptime.
	b.authority.clock.origin = time.Now().Add(-3 * time.Hour)
	before := clockRead(t, ctx, a, 1, 2)
	after := clockRead(t, ctx, b, 1, 2)
	if before < uint64(3*time.Hour) || after < before || after-before > uint64(time.Minute) {
		t.Fatalf("web clock discontinuity: %d -> %d", before, after)
	}
	call := func(h uint64, method uint32, args [7]uint64, in []byte, n uint32) answer {
		t.Helper()
		r, e := a.call(ctx, operation{identity: identity{3, 3, h}, method: method, arg: args, in: in, limit: n})
		if e != nil || r.code != 0 {
			t.Fatalf("h%d op%d returned code=%d err=%v", h, method, r.code, e)
		}
		return r
	}
	fd := call(Files, 3, [7]uint64{}, []byte("html/data"), 0).value
	r := call(Files, 9, [7]uint64{fd}, nil, maximum)
	if r.value != maximum || !bytes.Equal(r.out, data) {
		t.Fatal("pread prefix mismatch")
	}
	alias := call(Files, 6, [7]uint64{fd}, nil, 0).value
	if alias == fd {
		t.Fatal("dup returned original")
	}
	call(Files, 14, [7]uint64{alias, 2, 1}, nil, 0)
	if call(Files, 14, [7]uint64{fd, 1}, nil, 0).value != 0 || call(Files, 14, [7]uint64{alias, 1}, nil, 0).value != 1 {
		t.Fatal("FD flags were shared")
	}
	if !bytes.Equal(call(Files, 1, [7]uint64{fd}, nil, 13).out, data[:13]) || !bytes.Equal(call(Files, 1, [7]uint64{alias}, nil, 11).out, data[13:24]) {
		t.Fatal("ordinary read offset was not shared")
	}
	call(Files, 4, [7]uint64{alias}, nil, 0)
	b.authority.mu.Lock()
	sock := b.authority.install(&descriptor{kind: conn, id: 12}).value
	b.authority.mu.Unlock()
	r = call(Files, 12, [7]uint64{fd, sock, 17, 1, 8192}, nil, 0)
	if r.value != 37 || !bytes.Equal(tcp.sent.Bytes(), data[17:54]) {
		t.Fatal("sendfile partial progress")
	}
	ev := call(Wait, 10, [7]uint64{0, 0x800}, nil, 0).value
	ep := call(Wait, 4, [7]uint64{}, nil, 0).value
	call(Wait, 5, [7]uint64{ep, 1, ev, 1<<31 | 1, 0x44112233}, nil, 0)
	for range 2 {
		call(Files, 2, [7]uint64{ev}, le.AppendUint64(nil, 1), 0)
		r = call(Wait, 6, [7]uint64{ep}, make([]byte, 8), 128)
		if r.value != 1 || len(r.out) != 12 || le.Uint64(r.out[4:]) != 0x44112233 {
			t.Fatal("event lost")
		}
		if call(Wait, 6, [7]uint64{ep}, nil, 128).value != 0 {
			t.Fatal("repeated edge")
		}
	}
	testRemoteSelect(t, ctx, a, ev)
	wake := make(chan error, 1)
	go func() {
		r, e := a.call(ctx, operation{identity: identity{3, 4, Wait}, method: 7, arg: [7]uint64{16, 128, 87, uint64(2 * time.Second)}})
		if e == nil && r.code != 0 {
			e = portal.ErrProtocol
		}
		wake <- e
	}()
	for {
		b.authority.wordMu.Lock()
		n := len(b.authority.words[16])
		b.authority.wordMu.Unlock()
		if n != 0 {
			break
		}
		if delay(ctx, time.Millisecond) != nil {
			t.Fatal("wait registration timeout")
		}
	}
	if call(Wait, 7, [7]uint64{16, 132, 0, 1, 24, 87}, nil, 0).value != 1 {
		t.Fatal("requeue")
	}
	if call(Wait, 7, [7]uint64{24, 129, 1}, nil, 0).value != 1 {
		t.Fatal("wake")
	}
	if e := <-wake; e != nil {
		t.Fatal(e)
	}

	resumeWait := testRegistration(t, ctx, a, b, pages, ep, ev)
	testReceipts(t, ctx, a)
	result := make(chan error, 2)
	for _, mv := range movements {
		go func() { result <- mv.Run(ctx) }()
	}
	for range 2 {
		if e := <-result; e != nil {
			t.Fatal(e)
		}
	}
	if !pa.unfrozen.Load() || !pb.started[4].Load() {
		t.Fatal("movement release failed")
	}
	resumeWait()
	if shared {
		word.Store(42)
		testSharedWords(t, ctx, a, b, pages)
		word.Store(87)
	}
	testObservation(t, ctx, a, b, fd)
	call(Files, 2, [7]uint64{ev}, le.AppendUint64(nil, 1), 0)
	// Keep a queued prefix in a real remotely allocated pipe while the
	// last carrier is changing. A repeated query cannot consume bytes.
	pair := call(Wait, 1, [7]uint64{nonblock}, nil, 8).out
	reader, writer := uint64(le.Uint32(pair)), uint64(le.Uint32(pair[4:]))
	if n := call(Files, 2, [7]uint64{writer}, data[:100], 0).value; n != 100 {
		t.Fatal("pipe prefix", n)
	}
	poll := le.AppendUint64(nil, reader|1<<32)
	for i := 0; i < 2; i++ {
		row := call(Wait, 2, [7]uint64{}, poll, 8)
		if row.value != 1 || row.out[6] != 1 {
			t.Fatal("pipe readiness", row)
		}
	}
	resumeReady := interruptReady(t, ctx, a, b, ep, pages)
	// Emulate the supervisor notification only after a real authenticated
	// control exchange. The remote provider keeps a pending socket and FD.
	b.authority.mu.Lock()
	dsc := b.authority.fds[uint32(sock)]
	b.authority.onAccept(dsc)
	dsc.sent = 4096
	b.authority.pressure.second = 13
	b.authority.mu.Unlock()
	changed := make(chan struct{})
	movements[a].OnTransfer(func(ctx context.Context, released func() error) (fs.FS, error) {
		if released != nil {
			return nil, portal.ErrDenied
		}
		close(changed)
		return nil, nil
	})
	movements[b].OnTransfer(func(ctx context.Context, released func() error) (fs.FS, error) {
		if err := released(); err != nil {
			return nil, err
		}
		select {
		case <-changed:
			return image{fstest.MapFS{"html/data": {Data: data}}}, nil
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	})
	go func() { result <- movements[b].Watch(ctx) }()
	go func() {
		if err := movements[a].Watch(ctx); err != nil {
			result <- err
			return
		}
		result <- movements[a].Evacuate(ctx)
	}()
	for range 2 {
		if err := <-result; err != nil {
			t.Fatal(err)
		}
	}
	if r := b.authority.execute(ctx, operation{identity: identity{3, 3, Files}, sender: 2, method: 1, arg: [7]uint64{fd}, limit: 11}); r.code != 0 || !bytes.Equal(r.out, data[24:35]) {
		t.Fatal("ordinary offset changed across mount")
	}
	plan := b.authority.routes[5].plan
	for _, mv := range movements {
		if mv.PrepareMove(ctx, plan) != nil || mv.CommitMove(ctx, plan) != nil {
			t.Fatal("lost prepare or commit receipt")
		}
		other := plan
		other.Operation.Serial++
		if mv.PrepareMove(ctx, other) == nil || mv.CommitMove(ctx, other) == nil {
			t.Fatal("conflicting mount accepted")
		}
	}
	resumeReady()
	q := operation{identity: identity{3, 3, Files}, sender: 1, method: 1, arg: [7]uint64{reader}, limit: 128}
	if r := b.authority.execute(ctx, q); r.code != denied {
		t.Fatal("retired pipe access", r)
	}
	q.sender = 2
	if r := b.authority.execute(ctx, q); r.code != 0 || !bytes.Equal(r.out, data[:100]) {
		t.Fatal("lost pipe prefix", r)
	}
	if r := b.authority.execute(ctx, q); r.code != again {
		t.Fatal("duplicate bytes or premature EOF", r)
	}
	if r := b.authority.execute(ctx, operation{identity: q.identity, sender: 2, method: 4, arg: [7]uint64{writer}}); r.code != 0 {
		t.Fatal(r)
	}
	if r := b.authority.execute(ctx, q); r.code != 0 || r.value != 0 {
		t.Fatal("no EOF", r)
	}
	if !dsc.limited() || movements[b].Release() == nil {
		t.Fatal("premature socket release")
	}
	if pa.maps.Load() != 6 || pb.maps.Load() != 6 {
		t.Fatal("duplicate or missing mapping")
	}
	if r := b.authority.execute(ctx, operation{identity: identity{3, 3, Files}, sender: 1, method: 9, arg: [7]uint64{fd}, limit: 64}); r.code != denied {
		t.Fatal("source still admitted")
	}
	if r := b.authority.execute(ctx, operation{identity: identity{3, 3, Files}, sender: 2, method: 9, arg: [7]uint64{fd}, limit: 64}); r.code != 0 || !bytes.Equal(r.out, data[:64]) {
		t.Fatal("remount lost descriptor")
	}
	b.Attach(testNetwork{})
	if movements[b].Release() != nil || dsc.limited() || movements[b].Release() == nil {
		t.Fatal("bad socket release")
	}
}

type waitPages []byte

func (p waitPages) ReadAt(a uint64, d []byte) error {
	start := uint64(heapBase) + areaOffset(1)
	if a < start || a > start+uint64(len(p)) || copy(d, p[a-start:]) != len(d) {
		return portal.ErrDenied
	}
	return nil
}
func (p waitPages) WriteAt(uint64, []byte) error { return portal.ErrDenied }
func (p waitPages) Key(a uint64) (uint64, error) {
	if a < 4096 || a >= 8192 {
		return 0, portal.ErrDenied
	}
	return a - 4096, nil
}
func (p waitPages) ForwardLocal() error                     { return portal.ErrDenied }
func (p waitPages) PollLocal(int32, uint32) (uint32, error) { return 0, portal.ErrDenied }
func testRegistration(t *testing.T, ctx context.Context, a, b *Service, mem waitPages, ep, ev uint64) func() {
	call := func(s *Service, id uint64, method uint32, n int, args ...uint64) Reply {
		t.Helper()
		var raw []byte
		for _, x := range args {
			raw = le.AppendUint64(raw, x)
		}
		r, e := s.Handle(ctx, Request{Ticket: 1, PID: 3, TID: id, Handle: args[0], Method: method, Payload: raw[:n]}, mem)
		if e != nil || r.Business != 0 {
			t.Fatalf("tid=%d h=%d method=%d business=%d err=%v", id, args[0], method, r.Business, e)
		}
		return r
	}
	for _, id := range []uint64{3, 4, 5} {
		if call(a, id, 1, 28, 48, workerEpoch, 1000+id, 1).Value != portBase+id || call(a, id, 1, 28, 48, workerEpoch, 1000+id, 1).Value != portBase+id {
			t.Fatal("missing port")
		}
	}
	area := func(id uint64) []byte { return mem[4096*(id-1) : 4096*id] }
	register := func(id uint64, method uint32, seq, addr, count uint64) {
		r := area(id)
		clear(r)
		le.PutUint32(r, 1)
		size := uint64(96)
		if method == 3 {
			size = 112
			le.PutUint32(r, 3)
			le.PutUint32(r[24:], 16)
			le.PutUint64(r[96:], 0x1040)
			le.PutUint64(r[104:], 87<<32|1)
		}
		call(a, id, method, 64, wordHandle, workerEpoch, seq, portBase+id, 7, areaOffset(id), size|addr<<32, count<<32)
	}
	take := func(s *Service, id, seq uint64) {
		t.Helper()
		if call(s, id, 7, 24, portBase+id, workerEpoch, seq).Value != 3 {
			t.Fatal("not settled", id, seq)
		}
		reply := call(s, id, 1, 48, portBase+id, workerEpoch, seq+100, 0, 0, 48)
		if len(reply.Payload) != 64 || le.Uint64(reply.Payload[24:]) != seq || le.Uint64(reply.Payload[40:]) != 2 || le.Uint64(reply.Payload[48:]) != 1 {
			t.Fatal("invalid Port event", reply)
		}
		call(s, id, 3, 16, portBase+id, le.Uint64(reply.Payload))
	}
	register(4, 1, 2, 0x1020, 87)
	if call(a, 4, 7, 24, portBase+4, workerEpoch, 2).Value != 2 {
		t.Fatal("did not park")
	}
	register(3, 3, 3, 0x1020, 0)
	take(a, 3, 3)
	if le.Uint64(area(3)[64:]) != 1 {
		t.Fatal("private pair requeue")
	}
	register(5, 2, 4, 0x1040, 1)
	take(a, 5, 4)
	take(a, 4, 2)
	if le.Uint64(area(5)[64:]) != 1 {
		t.Fatal("wake lost")
	}
	clear(area(3))
	le.PutUint32(area(3)[28:], 12)
	call(a, 3, 3, 60, readyHandle, workerEpoch, 5, portBase+3, 7, areaOffset(3), 108|ep<<32, 1)
	take(a, 3, 5)
	if le.Uint32(area(3)[88:]) != 12 || le.Uint64(area(3)[100:]) != 0x44112233 {
		t.Fatal("epoll lost event")
	}
	// Both registrations traverse the authenticated association. The output
	// follows the immutable normalized input inside the reserved area.
	row := area(3)
	clear(row)
	le.PutUint32(row[24:], 16)
	le.PutUint32(row[28:], 4)
	le.PutUint64(row[96:], ev|1<<32)
	le.PutUint64(row[104:], ev|4<<32)
	call(a, 3, 1, 56, readyHandle, workerEpoch, 6, portBase+3, 7, areaOffset(3), 116|2<<32)
	take(a, 3, 6)
	if le.Uint64(row[64:]) != 2 || le.Uint32(row[112:]) != 0x40001 || le.Uint64(row[96:]) != ev|1<<32 {
		t.Fatal("poll lost repeated fd")
	}
	clear(row)
	le.PutUint32(row[24:], 80)
	le.PutUint32(row[28:], 72)
	row[96] = 3
	bit := byte(1 << (ev % 8))
	row[104+ev/8], row[128+ev/8] = bit, bit
	call(a, 3, 2, 56, readyHandle, workerEpoch, 7, portBase+3, 7, areaOffset(3), 248|192<<32)
	take(a, 3, 7)
	if le.Uint64(row[64:]) != 2 || row[176+ev/8] != bit || row[200+ev/8] != bit || row[224+ev/8] != 0 {
		t.Fatal("select lost second bit")
	}
	register(4, 1, 20, 0x1020, 87)
	if call(a, 4, 7, 24, portBase+4, workerEpoch, 20).Value != 2 {
		t.Fatal("early settlement")
	}
	return func() {
		stale, err := a.call(ctx, operation{identity: identity{3, 4, portBase + 4}, method: 7, arg: [7]uint64{workerEpoch, 20}})
		if err != nil || stale.code != denied {
			t.Fatal("stale route accepted", err, stale)
		}
		register(3, 2, 21, 0x1020, 1)
		take(a, 3, 21)
		take(b, 4, 20)
		if le.Uint64(area(3)[64:]) != 1 || le.Uint64(area(4)[64:]) != 0 {
			t.Fatal("old waiter failed after movement")
		}
	}
}

type webStub struct {
	m.Platform
	source, shared    bool
	maps              atomic.Int32
	unfrozen, drained atomic.Bool
	started, stopped  [6]atomic.Bool
}

const point = 0x20a19e6

func (p *webStub) setup(manager uint64, plan []byte) (WebPlatform, Image, error) {
	img := Image{Backing: [16]byte{1}, Build: [32]byte{42}, Point: point, Profile: [8]uint64{62, 1, 832, 1, 0xcd5, 7, 576, 256}, Plan: []byte("authenticated local plan")}
	if p.shared {
		img.Plan = sharedTestPlan()
	}
	if manager != 11 || p.source && plan != nil || !p.source && !bytes.Equal(plan, img.Plan) {
		return nil, Image{}, portal.ErrDenied
	}
	return p, img, nil
}
func (p *webStub) Regions(pid uint64) ([][4]uint64, error) {
	if pid != 3 && pid != 2 {
		return nil, portal.ErrDenied
	}
	return [][4]uint64{{0x3600000, 2 << 20, 3, 0}, {0x3800000, 256 << 10, 3, 2 << 20}, {0x6000000, 1 << 20, 3, 3 << 20}}, nil
}
func (p *webStub) Bind(pid, va, n, flags, off, manager, alloc, join, mode uint64) error {
	if pid != 3 && pid != 2 || manager != 11 || p.source != (mode == 1) {
		return portal.ErrDenied
	}
	p.maps.Add(1)
	return nil
}
func (p *webStub) Stop(pid, tid uint64) ([]byte, [3]uint64, error) {
	if !p.source || pid != min(tid, 3) || tid < 2 || tid > 5 {
		return nil, [3]uint64{}, portal.ErrDenied
	}
	b, _ := binary.Append(nil, le, m.Context{Machine: 62, PC: point, SP: 0x600fac8, TLS0: 0x600fd00, ExtKind: 1, ExtBytes: 832})
	return append(b, make([]byte, 832)...), [3]uint64{tid, 1, 2}, nil
}
func (p *webStub) Install(pid, tid uint64, b []byte) ([3]uint64, error) {
	if p.source || pid != min(tid, 3) || tid < 2 || tid > 5 || p.maps.Load() != map[bool]int32{true: 6, false: 3}[pid == 2] || len(b) != 352+832 || le.Uint64(b[8:]) != point {
		return [3]uint64{}, portal.ErrDenied
	}
	return [3]uint64{tid, 5, 6}, nil
}
func (p *webStub) Resume(pid, tid, run uint64, w [3]uint64) error {
	if p.source || pid != min(tid, 3) || tid < 2 || tid > 5 || run != 2 || w != [3]uint64{tid, 5, 6} || p.started[tid].Swap(true) {
		return portal.ErrDenied
	}
	return nil
}
func (p *webStub) InspectStart(pid, tid, run uint64) (bool, bool) {
	if p.source || pid != min(tid, 3) || tid < 2 || tid > 5 || run != 2 {
		return false, false
	}
	return p.started[tid].Load(), true
}
func (p *webStub) Retire(pid, tid uint64, w [3]uint64) error {
	if !p.source || pid != min(tid, 3) || tid < 2 || tid > 5 || w != [3]uint64{tid, 1, 2} || p.stopped[tid].Swap(true) {
		return portal.ErrDenied
	}
	return nil
}
func (p *webStub) Unfreeze() error {
	if !p.source || !p.stopped[4].Load() {
		return portal.ErrDenied
	}
	p.unfrozen.Store(true)
	return nil
}
func (p *webStub) Drain() error {
	if !p.source || !p.unfrozen.Load() || p.drained.Swap(true) {
		return portal.ErrDenied
	}
	return nil
}
func (p *webStub) State(stage, mode uint64, b []byte) error {
	if len(b) != stateBytes || p.source != (mode == 1) {
		return portal.ErrDenied
	}
	if p.source {
		if stage == 5 && !p.drained.Load() {
			return portal.ErrDenied
		}
		le.PutUint64(b, stage)
	} else if le.Uint64(b) != stage {
		return portal.ErrDenied
	}
	return nil
}
