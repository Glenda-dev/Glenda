package khi

import (
	"bytes"
	"math"
	"sync"
	"testing"
)

func fixture() Boot {
	return Boot{Offered: 271, Required: 271, Instance: 7, Generation: 3, Depth: 64, Self: 0x41000000, CounterHz: 24000000, Desc: 0x41001000, Avail: 0x41002000, Used: 0x41003000, Pool: 0x41004000, Events: 0x41005000, CatalogGen: 1, Affinity: []uint64{0, 1}, Regions: []Region{
		{0x40000000, 0x1000000, 1, 3, 1},
		{0x41000000, 4096, 2, 1, 1},
		{0x41001000, 8192, 3, 3, 1},
		{0x41003000, 4096, 4, 1, 1},
		{0x41004000, 4096, 3, 3, 1},
		{0x41005000, 4096, 4, 1, 1},
	}}
}

func TestBootWireAndInvalidSnapshots(t *testing.T) {
	b := fixture()
	p, err := b.Encode(Hardware)
	if err != nil || len(p) != 416 || le.Uint32(p[72:]) != 160 || le.Uint32(p[76:]) != 224 || le.Uint64(p[112:]) != 4096 || le.Uint64(p[128:]) != 128 {
		t.Fatal(err, p)
	}
	for _, m := range []Backend{Hardware, Hosted} {
		decoded, err := Decode(m, b.Self, p)
		if err != nil {
			t.Fatal(err)
		}
		other, err := decoded.Encode(m)
		if err != nil || !bytes.Equal(p, other) {
			t.Fatal("wire mismatch")
		}
		for i := range p {
			if _, err := Decode(m, b.Self, p[:i]); err == nil {
				t.Fatal("truncated", i)
			}
		}
		for _, off := range []int{0, 4, 6, 8, 12, 14, 16, 26, 48, 50, 51, 52, 54, 56, 72, 76, 80, 88, 96, 104, 112, 120, 128, 136, 144, 160, 176, 184, 192, 200, 208, 216, 224, 232, 248, 256} {
			bad := bytes.Clone(p)
			bad[off] ^= 1
			if _, err := Decode(m, b.Self, bad); err == nil {
				t.Fatal("accepted corrupt field", off)
			}
		}
	}
	b.Regions[0].Access = 7
	if _, err := b.Encode(Hosted); err == nil {
		t.Fatal("hosted W+X")
	}
	if _, err := b.Encode(Hardware); err != nil {
		t.Fatal(err)
	}
	b.Payload, b.PayloadBytes = b.Self, math.MaxUint64
	if _, err := b.Encode(Hardware); err == nil {
		t.Fatal("overflow")
	}
}

type harness struct {
	*testing.T
	h      *Host
	q      *Ring
	events []byte
}

func setup(t *testing.T, m Backend, b Boot) *harness {
	e := make([]byte, page)
	h, err := NewHost(m, b, e)
	if err != nil {
		t.Fatal(err)
	}
	p := Pages{make([]byte, page), make([]byte, page), make([]byte, page), make([]byte, page)}
	q, err := NewRing(m, b, p)
	if err != nil {
		t.Fatal(err)
	}
	return &harness{t, h, q, e}
}

func req(op Op, target, gen uint64, p ...uint64) Request {
	r := Request{Op: op, Target: target, Gen: gen}
	copy(r.P[:], p)
	return r
}

func (x *harness) call(want Status, r Request) Response {
	x.Helper()
	seq, s := x.q.Publish(r)
	if s != OK {
		x.Fatal(s)
	}
	if more, s := x.h.Drain(x.q, 16); s != OK || more {
		x.Fatal(more, s)
	}
	reply, s := x.q.Reap()
	if s != OK || reply.Status != want || reply.Seq != seq {
		x.Fatalf("request %+v: reply %+v status %v want %v", r, reply, s, want)
	}
	return reply
}

func (x *harness) event() Event {
	e, ok := ReadEvent(x.events)
	if !ok {
		x.Fatal("unstable event")
	}
	return e
}

func TestFrozenAcceptAndDirectReturn(t *testing.T) {
	for _, m := range []Backend{Hardware, Hosted} {
		x := setup(t, m, fixture())
		f, other := x.h.HardwareExit, x.h.HostedReturn
		if m == Hosted {
			f, other = other, f
		}
		if other(0, 1, [5]uint64{Yield}).Status != Unsupported {
			t.Fatal("wrong backend")
		}
		e := x.event()
		if e.Stamp != 2 || e.Seq != 1 || e.Flags != 1 || e.CPUGen != 1 || e.Deadline != math.MaxUint64 {
			t.Fatal(e)
		}
		idle := f(0, 1, [5]uint64{Idle, e.Seq, 100})
		if !x.h.MaySleep(idle, 255, false) {
			t.Fatal("idle")
		}
		x.call(OK, req(Accept, 7, 3, 271))
		var want [128]byte
		putWords(want[:], 1, 1, 7, 3, 271, 0, 0, 0, 1, 0, 271, 0, 0, 0, 0, 0)
		if !bytes.Equal(x.q.pages.Pool[:128], want[:]) || le.Uint64(x.q.pages.Used[4:]) != 64<<32 {
			t.Fatal("fixture bytes")
		}
		if x.h.MaySleep(idle, 255, false) {
			t.Fatal("missed event")
		}
		if f(0, 1, [5]uint64{Notify, 0, 3, 0, 3}).Status != OK || f(0, 1, [5]uint64{Notify, 0, 3, 0, 2}).Status != Stale || f(0, 1, [5]uint64{Leave, 5}).Status != Invalid {
			t.Fatal("direct")
		}
		x.call(Denied, req(Accept, 7, 3, 271))
	}
}

func TestRingWrapSnapshotsAndSealing(t *testing.T) {
	q := setup(t, Hardware, fixture()).q
	for i := 1; i <= 65537; i++ {
		if seq, s := q.Publish(req(Ipi, 0, 1)); s != OK || seq != uint64(i) {
			t.Fatal(seq, s)
		}
		w, s := q.Take()
		if s != OK || w.Request().Seq != uint64(i) {
			t.Fatal(s)
		}
		q.pages.Pool[0] = 255
		if w.Request().Op != Ipi || q.Complete(w, result(OK)) != OK || q.Complete(w, result(OK)) != Stale {
			t.Fatal("snapshot")
		}
		if r, s := q.Reap(); s != OK || r.Seq != uint64(i) {
			t.Fatal(r, s)
		}
	}
	for _, corrupt := range []func(Pages){
		func(p Pages) { p.Desc[0]++ },
		func(p Pages) { p.Desc[12]++ },
		func(p Pages) { p.Avail[2] = 99 },
		func(p Pages) { p.Avail[4] = 1 },
		func(p Pages) { p.Pool[8] = 2 },
	} {
		q := setup(t, Hardware, fixture()).q
		q.Publish(req(Accept, 7, 3, 271))
		corrupt(q.pages)
		if _, s := q.Take(); s != Closed {
			t.Fatal(s)
		}
		if _, s := q.Ready(); s != Closed || le.Uint32(q.pages.Used) != 0 {
			t.Fatal("unsafe write")
		}
	}
}

func TestFullConcurrentAndOutOfOrder(t *testing.T) {
	x := setup(t, Hosted, fixture())
	var group sync.WaitGroup
	for range 32 {
		group.Go(func() {
			if _, s := x.q.Publish(req(Ipi, 0, 1)); s != OK {
				t.Error(s)
			}
		})
	}
	group.Wait()
	if _, s := x.q.Publish(Request{}); s != Again {
		t.Fatal(s)
	}
	if x.h.HostedReturn(0, 1, [5]uint64{Yield}).Status != OK {
		t.Fatal("full ring blocked yield")
	}
	var batch [32]Work
	for i := range batch {
		w, s := x.q.Take()
		if s != OK || w.Request().Seq != uint64(i+1) {
			t.Fatal(s)
		}
		batch[i] = w
	}
	for i := 31; i >= 0; i-- {
		if x.q.Complete(batch[i], result(OK)) != OK {
			t.Fatal("complete")
		}
	}
	for i := 31; i >= 0; i-- {
		if r, s := x.q.Reap(); s != OK || r.Seq != uint64(i+1) {
			t.Fatal(r, s)
		}
	}
	x.h.Recall()
	if x.event().Pending&StopEvent == 0 {
		t.Fatal("recall")
	}
}

func TestAckTimerAndIpi(t *testing.T) {
	x := setup(t, Hosted, fixture())
	x.call(OK, req(Accept, 7, 3, 271))
	old := x.event()
	x.call(OK, req(Ipi, 0, 1, 3))
	x.call(OK, req(EventAck, 0, 1, old.Seq, IPIEvent|ControlEvent, 1))
	if x.event().Pending != IPIEvent|ControlEvent {
		t.Fatal("cleared new fact")
	}
	x.call(Invalid, req(EventAck, 0, 1, x.event().Seq, ControlEvent, 99))
	x.call(OK, req(EventAck, 0, 1, x.event().Seq, ControlEvent|IPIEvent, 4))
	if x.event().Pending != 0 {
		t.Fatal("ack self wake")
	}
	if r := x.call(OK, req(Ipi, 0, 1)); r.R[0] != 0 {
		t.Fatal("ipi not cleared")
	}
	x.call(OK, req(Timer, 0, 1, 10, 3))
	x.h.Advance(20)
	if e := x.event(); e.Deadline != 22 || e.Pending&TimerEvent == 0 {
		t.Fatal(e)
	}
	x.call(OK, req(Timer, 0, 1, 0, 0))
	if x.event().Deadline != math.MaxUint64 {
		t.Fatal("timer armed")
	}
	if ns, ok := HostedWaitNS(1, 24000000); !ok || ns != 42 {
		t.Fatal(ns)
	}
	if ticks, ok := HostedTicks(math.MaxUint64, 1000000000); !ok || ticks != math.MaxUint64 {
		t.Fatal(ticks)
	}
	if _, ok := HostedTicks(math.MaxUint64, math.MaxUint64); ok {
		t.Fatal("overflow")
	}
}

func TestSlowAdmissionAndCPUStart(t *testing.T) {
	b := fixture()
	b.Regions = append(b.Regions, Region{0x42000000, page, 6, 5, 1})
	x := setup(t, Hardware, b)
	x.call(OK, req(Accept, 7, 3, 271))
	x.call(Denied, req(CpuStart, 1, 1, b.Self, 99))
	r := x.call(Pending, req(CpuStart, 1, 1, 0x42000000, 99))
	id := r.R[0]
	job, ok := x.h.Claim()
	if !ok || job.EntryArgs != [4]uint64{b.Self, b.Size(), 1, 99} || job.ID != id {
		t.Fatal(job)
	}
	x.call(Busy, req(Forget, id, 3, r.Seq))
	x.call(OK, req(Cancel, id, 3, r.Seq))
	if !x.h.CancellationRequested(id) {
		t.Fatal("cancel")
	}
	x.call(Pending, req(Poll, id, 3, r.Seq))
	if x.h.Settle(id, OK) != OK || x.h.Settle(id, OK) != Stale {
		t.Fatal("settlement")
	}
	if v := x.call(OK, req(Poll, id, 3, r.Seq)); v.R[0] != 2 {
		t.Fatal(v)
	}
	x.call(OK, req(Forget, id, 3, r.Seq))
	x.call(Stale, req(Poll, id, 3, r.Seq))
	x.call(Stale, req(Ipi, 1, 1, 7))
	x.call(OK, req(Ipi, 1, 2, 7))
	if e, ok := ReadEvent(x.events[64:]); !ok || e.CPUGen != 2 || e.Pending != IPIEvent {
		t.Fatal(e)
	}
}

func TestDeviceResetLateCompletionAndPhysicalRefusal(t *testing.T) {
	b := fixture()
	data := []Region{{0x42000000, page, 3, 3, 2}, {0x42001000, page, 4, 1, 2}}
	b.Regions = append(b.Regions, data...)
	x := setup(t, Hardware, b)
	spec := DeviceSpec{Type: 2, Transport: 1, Queues: 1, Advertised: 1, Config: []byte{3, 4}, Data: b.Regions[2:3]}
	if _, s := x.h.Attach(spec); s != Denied {
		t.Fatal("aliased control pages", s)
	}
	spec.Data = data
	if id, s := x.h.Attach(spec); id != 1 || s != OK {
		t.Fatal(id, s)
	}
	x.call(OK, req(Accept, 7, 3, 271))
	if r := x.call(OK, req(DeviceNext, 7, 3, 1, 0)); r.R != [6]uint64{1, 1, 2, 1, 1, 1} {
		t.Fatal(r)
	}
	if r := x.call(OK, req(DeviceInfo, 1, 1, 0)); r.R != [6]uint64{1, 2, 1027} {
		t.Fatal(r)
	}
	x.call(Unsupported, req(Features, 1, 1, 2))
	x.call(OK, req(Features, 1, 1, 1))
	x.call(Busy, req(DeviceState, 1, 1, 1))
	x.call(Denied, req(QueueSet, 1, 1, 8<<32, b.Desc, 0x42000100, 0x42001000))
	x.call(OK, req(QueueSet, 1, 1, 8<<32, 0x42000000, 0x42000100, 0x42001000))
	x.call(OK, req(DeviceState, 1, 1, 1))
	if x.h.HardwareExit(0, 1, [5]uint64{Notify, 1, 1, 0, 1}).Status != OK || x.h.Completed(1, 1, 0, 1) != OK {
		t.Fatal("notification")
	}
	if r := x.call(OK, req(DeviceAck, 1, 1, 1, 1)); r.R[0] != 1 {
		t.Fatal("stale irq ack")
	}
	x.call(OK, req(DeviceAck, 1, 1, 2, 1))
	r := x.call(Pending, req(DeviceState, 1, 1, 2))
	job, ok := x.h.Claim()
	if !ok || x.h.Completed(1, 1, 0, 1) != Closed || x.h.Settle(job.ID, OK) != OK {
		t.Fatal("drain")
	}
	if x.h.Completed(1, 1, 0, 1) != Stale {
		t.Fatal("late completion")
	}
	if v := x.call(OK, req(Poll, job.ID, 3, r.Seq)); v.R[4] != 2 || v.R[0] != discovered {
		t.Fatal(v)
	}
	x.call(Stale, req(DeviceNext, 7, 3, 1, 0))
	for op := RegionQuery; op <= Irq; op++ {
		x.call(Unsupported, req(op, 1, 2))
	}
}

func TestSharedStreamBackpressureAndEOF(t *testing.T) {
	for _, mode := range []Backend{Hardware, Hosted} {
		b := fixture()
		b.Offered |= 64
		const rw, ro = 0x42000000, 0x42001000
		data := []Region{{rw, page, 3, 3, 2}, {ro, page, 4, 1, 2}}
		b.Regions = append(b.Regions, data...)
		x := setup(t, mode, b)
		config := make([]byte, 32)
		putWords(config, 1, 0, 65536, 65536)
		spec := DeviceSpec{Type: 1, Transport: 3, Queues: 2, Config: config, Data: data}
		if _, s := x.h.Attach(spec); s != OK {
			t.Fatal(s)
		}
		x.call(OK, req(Accept, 7, 3, b.Offered))
		x.call(OK, req(Features, 1, 1, 0))
		x.call(OK, req(QueueSet, 1, 1, 8<<32, rw, rw+128, ro))
		x.call(OK, req(QueueSet, 1, 1, 8<<32|1, rw+256, rw+386, ro+256))
		x.call(OK, req(DeviceState, 1, 1, 1))
		a, u := make([]byte, page), make([]byte, page)
		stream, s := x.h.BindChannel(1, 1, []ChannelMemory{{data[0], a}, {data[1], u}})
		if s != OK {
			t.Fatal(s)
		}
		putWords(a, ro+512, 32|2<<32)
		putWords(a[256:], rw+512, 5)
		copy(a[512:], "hello")
		le.PutUint16(a[388:], 1)
		le.PutUint16(a[130:], 1)
		if _, s := stream.Receive(make([]byte, 4)); s != Again || le.Uint32(u[256:]) != 0 {
			t.Fatal("partial TX")
		}
		dst := make([]byte, 10)
		if n, s := stream.Receive(dst); s != OK || n != 5 || string(dst[:n]) != "hello" || le.Uint64(u[260:]) != 0 {
			t.Fatal(n, s)
		}
		if n, s := stream.Send(dst[:5]); s != OK || n != 5 || string(u[512:517]) != "hello" || le.Uint64(u[4:]) != 5<<32 {
			t.Fatal(n, s)
		}
		if stream.CloseSend() != OK {
			t.Fatal("close")
		}
		le.PutUint16(a[130:], 2)
		if n, s := stream.Send(nil); s != OK || n != 0 || le.Uint64(u[12:]) != 0 {
			t.Fatal("eof", n, s)
		}
		putWords(a[256:], rw, 5)
		le.PutUint16(a[388:], 2)
		if _, s := stream.Receive(dst); s != Denied {
			t.Fatal("queue alias", s)
		}
	}
}
