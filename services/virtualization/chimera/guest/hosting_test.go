package guest

import (
	"glenda/services/virtualization/chimera/khi"
	"runtime"
	"testing"
)

func TestSharedBootAndControlBetweenCarriers(t *testing.T) {
	old := HostGate
	defer func() { HostGate = old }()
	mem := make([]byte, ramBytes+4096)
	ram := (pointer(t, mem) + 4095) &^ uint64(4095)
	payload := make([]byte, 8192)
	payload[0] = 7
	for _, mode := range []khi.Backend{khi.Hardware, khi.Hosted} {
		args := [16]uint64{5, ram, ramBytes, pointer(t, payload), 8192, 4096, uint64(mode) - 1, 1, 24000000, 1, 32768, 0}
		args[14] = 1
		if mode == khi.Hardware {
			args[15] = 1
		}
		guestMem := func(gpa, n uint64) []byte { return data(ram+gpa-ramBase, n) }
		var device func(uint64, uint64, uint64, uint64, uint64, uint64, uint64) uint64
		HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
			if op != 8 && op != 9 {
				return device(g, h, op, a, b, c, d)
			}
			if mode != khi.Hardware || machine.ram != 0 || b > 992 || b > 4096-c%4096 || !inRAM(c, b) {
				t.Fatal(op, b, c)
			}
			buf := HostBuffer(a, b)
			if op == 8 {
				return uint64(copy(buf, guestMem(c, b)))
			}
			return uint64(copy(guestMem(c, b), buf))
		}
		prior := machine
		invalid := args
		invalid[14] = 4
		Dispatch(invalid[:])
		if invalid[0] == 0 || machine != prior {
			t.Fatal("unknown supervisor option changed state")
		}
		Dispatch(args[:])
		if args[0] != 0 || args[1] != ramBase || args[2] != khBase || args[3] != 416 || guestMem(ramBase, 1)[0] != 7 {
			t.Fatal(args)
		}
		b, err := khi.Decode(mode, args[2], guestMem(args[2], args[3]))
		if err != nil {
			t.Fatal(err)
		}
		page := func(addr uint64) []byte { return guestMem(addr, 4096) }
		q, err := khi.NewRing(mode, b, khi.Pages{Desc: page(b.Desc), Avail: page(b.Avail), Used: page(b.Used), Pool: page(b.Pool)})
		if err != nil {
			t.Fatal(err)
		}
		carrier := uint64(4)
		if mode == khi.Hosted {
			carrier = 6
		}
		wrong := [16]uint64{10 - carrier, 0, khi.Yield}
		Dispatch(wrong[:])
		if int64(wrong[2]) != -1 {
			t.Fatal("wrong carrier")
		}
		direct := func(fn uint64, a, b, c, d uint64) [16]uint64 {
			t.Helper()
			p := [16]uint64{carrier, 0, fn, a, b, c, d}
			Dispatch(p[:])
			if p[0] != 0 || p[2] != 0 {
				t.Fatal(p)
			}
			return p
		}
		call := func(op khi.Op, target, gen uint64, args ...uint64) khi.Response {
			t.Helper()
			r := khi.Request{Op: op, Target: target, Gen: gen}
			copy(r.P[:], args)
			seq, s := q.Publish(r)
			if s != khi.OK {
				t.Fatal(s)
			}
			direct(khi.Notify, 0, 3, 0, 3)
			reply, s := q.Reap()
			if s != khi.OK || reply.Status != khi.OK || reply.Seq != seq {
				t.Fatal(s, reply, r)
			}
			return reply
		}
		for _, fn := range []uint64{khi.Idle, khi.Yield, khi.Leave} {
			foreign := [16]uint64{carrier, 1, fn, 1, 100}
			Dispatch(foreign[:])
			if foreign[0] != 1 || foreign[2] != fn || foreign[10] != 0 || machine.kh.sealed {
				t.Fatal("other CPU submitted direct return", fn, foreign)
			}
		}
		if direct(khi.Idle, 1, 0, 0, 0)[10] != 0 || direct(khi.Idle, 0, ^uint64(0), 0, 0)[10] != 0 {
			t.Fatal("invalid sleeper")
		}
		snapshot := [16]uint64{3}
		Dispatch(snapshot[:])
		if snapshot[0] != 0 || snapshot[3] != 1 || snapshot[4] != 1 || snapshot[5] != 0 ||
			snapshot[6] != ^uint64(0) || snapshot[7] != 0 {
			t.Fatal("bad idle snapshot", snapshot)
		}
		if direct(khi.Idle, 1, 100, 0, 0)[10] != 2 {
			t.Fatal("idle")
		}
		if call(khi.Accept, 7, 3, 31).R[0] != 31 {
			t.Fatal("accept")
		}
		if direct(khi.Yield, 0, 0, 0, 0)[10] != 1 {
			t.Fatal("yield")
		}
		if call(khi.DeviceNext, 7, 3, 1, 0).R[0] != 1 {
			t.Fatal("catalog")
		}
		call(khi.Features, 1, 1, versionOne)
		for i := uint64(0); i < 2; i++ {
			base := dataBase + 4096*i
			call(khi.QueueSet, 1, 1, 8<<32|i, base, base+128, base+256)
		}
		call(khi.DeviceState, 1, 1, 1)
		tx := page(dataBase + 4096)
		descriptor(tx, dataBase+8192-ramBase, 5, 0, 0)
		copy(page(dataBase+8192), "hello")
		tx[130] = 1
		writes := 0
		device = func(g, h, op, a, b, c, d uint64) uint64 {
			if op == 1 {
				return 0
			}
			if op != 2 || string(data(a, b)) != "hello" {
				t.Fatal(op)
			}
			writes++
			return b
		}
		direct(khi.Notify, 1, 1, 1, 1)
		direct(khi.Notify, 1, 1, 1, 1)
		if writes != 1 || le16(tx[258:]) != 1 {
			t.Fatal(writes)
		}
		// Cross the full u16 wire range with the real resident decoder and
		// both RAM providers. A second bell cannot republish a completion.
		req := khi.Request{Op: khi.DeviceNext, Target: 7, Gen: 3, P: [4]uint64{1}}
		for _, mixed := range []bool{false, true} {
			other := req
			other.P[1] = 1
			if mixed {
				other = khi.Request{Op: khi.Timer, Gen: 1, P: [4]uint64{999}}
			}
			a, sa := q.Publish(req)
			b, sb := q.Publish(other)
			if sa != khi.OK || sb != khi.OK {
				t.Fatal(mode, sa, sb)
			}
			direct(khi.Notify, 0, 3, 0, 3)
			direct(khi.Notify, 0, 3, 0, 3)
			if !mixed {
				a, b = b, a
			}
			for _, seq := range []uint64{a, b} {
				r, status := q.Reap()
				if status != khi.OK || r.Status != khi.OK || r.Seq != seq {
					t.Fatal(mode, mixed, r, status, seq)
				}
			}
			if _, s := q.Reap(); s != khi.Again {
				t.Fatal("duplicate completion", s)
			}
		}
		first := machine.kh.seq
		for batch := 0; batch < 2048; batch++ {
			for j := 0; j < 32; j++ {
				seq, result := q.Publish(req)
				if result != khi.OK || seq != first+uint64(batch*32+j+1) {
					t.Fatal(mode, seq, result)
				}
			}
			if _, result := q.Publish(req); result != khi.Again {
				t.Fatal("full", result)
			}
			if batch == 0 {
				if direct(khi.Yield, 0, 0, 0, 0)[10] != 1 {
					t.Fatal("full yield")
				}
				direct(khi.Idle, 1, 0, 0, 0)
				direct(khi.Notify, 1, 1, 1, 1)
				if _, result := q.Reap(); result != khi.Again || writes != 1 {
					t.Fatal("control progress without doorbell", result, writes)
				}
			}
			direct(khi.Notify, 0, 3, 0, 3)
			direct(khi.Notify, 0, 3, 0, 3)
			for j := 0; j < 32; j++ {
				reply, result := q.Reap()
				if result != khi.OK || reply.Seq != first+uint64(batch*32+j+1) || reply.Status != khi.OK || reply.R[0] != 1 {
					t.Fatal(mode, batch, j, reply, result)
				}
			}
		}
		if machine.kh.seq != first+65536 || le16(page(b.Used)[2:]) != uint16(first) {
			t.Fatal("lost absolute sequence on wrap", mode, first, machine.kh.seq)
		}
		checkSlowRecords(t, q, func() { direct(khi.Notify, 0, 3, 0, 3) })
		call(khi.Timer, 0, 1, 500, 20)
		p := [16]uint64{3, 13: 541}
		Dispatch(p[:])
		e, ok := khi.ReadEvent(page(b.Events))
		if !ok || e.Deadline != 560 || e.Pending&7 != 7 || p[2] != 8 {
			t.Fatal(e, p)
		}
		reads := 0
		device = func(g, h, op, a, b, c, d uint64) uint64 {
			if op != 3 || b != 512 || c != 0 {
				t.Fatal(op, b, c)
			}
			reads++
			dst := HostBuffer(a, b)
			for i := range dst {
				dst[i] = byte(reads)
			}
			return uint64(len(dst))
		}
		addr := uint64(dataBase + block*dataExtent)
		disk := page(addr)
		clear(disk)
		call(khi.Features, 2, 1, versionOne)
		call(khi.QueueSet, 2, 1, 8<<32, addr, addr+128, addr+256)
		call(khi.DeviceState, 2, 1, 1)
		off := uint32(addr - ramBase)
		descriptor(disk, off+384, 16, 1, 1)
		descriptor(disk[16:], off+512, 512, 3, 2)
		descriptor(disk[32:], off+400, 1, 2, 0)
		disk[128] = 1
		disk[130], disk[400] = 1, 255
		direct(khi.Notify, 2, 1, 0, 1)
		if reads != 1 || disk[258] != 0 || disk[400] != 255 || disk[512] != 0 {
			t.Fatal("premature commit")
		}
		direct(khi.Yield, 0, 0, 0, 0)
		if reads != 1 || disk[258] != 1 || disk[400] != 0 || disk[512] != 1 {
			t.Fatal("sector delivery")
		}
		disk[130], disk[400] = 2, 255
		direct(khi.Notify, 2, 1, 0, 1)
		seq, status := q.Publish(khi.Request{Op: khi.DeviceState, Target: 2, Gen: 1, P: [4]uint64{3}})
		if status != khi.OK {
			t.Fatal(status)
		}
		direct(khi.Notify, 0, 3, 0, 3)
		reply, result := q.Reap()
		if result != khi.OK || reply.Status != khi.Pending || reply.Seq != seq || reply.R[0] == 0 {
			t.Fatal(reply, result)
		}
		if machine.kh.resets.inflight != 1 || machine.devices[block].state != 4 || machine.deferred.payload == 0 {
			t.Fatal("detach committed before quiescence")
		}
		call(khi.Cancel, reply.R[0], 3, seq)
		if machine.devices[block].state != 3 || machine.kh.resets.inflight != 0 || machine.deferred.payload == 0 {
			t.Fatal("cancel failed to restore the running binding")
		}
		call(khi.Forget, reply.R[0], 3, seq)
		seq, status = q.Publish(khi.Request{Op: khi.DeviceState, Target: 2, Gen: 1, P: [4]uint64{3}})
		if status != khi.OK {
			t.Fatal(status)
		}
		direct(khi.Notify, 0, 3, 0, 3)
		receipt, result := q.Reap()
		if result != khi.OK || receipt.Status != khi.Pending || receipt.Seq != seq || receipt.R[0] <= reply.R[0] {
			t.Fatal(receipt, result)
		}
		reply = receipt
		if mode == khi.Hardware {
			direct(khi.Yield, 0, 0, 0, 0)
		} else {
			machine.tick(machine.deferred.deadline - 1)
			if machine.kh.resets.inflight != 1 {
				t.Fatal("early retirement")
			}
			machine.tick(machine.deferred.deadline)
		}
		if machine.deferred.payload != 0 || machine.deferred.status != 0 || machine.deferred.queue.ready ||
			machine.deferred.generation != 0 || machine.devices[block].state != 5 || machine.kh.resets.inflight != 0 {
			t.Fatal("retained loan")
		}
		direct(khi.Yield, 0, 0, 0, 0)
		if reads != 2 || disk[258] != 1 || disk[400] != 255 || disk[512] != 1 ||
			machine.deferred.published != 1 || machine.deferred.dropped != 1 || machine.deferred.generation != 0 ||
			machine.deferred.data != ([512]byte{}) {
			t.Fatal("late delivery after detach")
		}
		call(khi.Poll, reply.R[0], 3, seq)
		call(khi.Forget, reply.R[0], 3, seq)
		bad := [16]uint64{carrier, 0, khi.Leave, 0}
		Dispatch(bad[:])
		if int64(bad[2]) != -2 || machine.kh.sealed {
			t.Fatal("invalid leave retired live context")
		}
		if direct(khi.Leave, 2, 42, 0, 0)[12] != 42 {
			t.Fatal("leave")
		}
		if !machine.kh.sealed || machine.ram|machine.gate != 0 || machine.indirect {
			t.Fatal("retained authority")
		}
		// No old callback may publish a timer, dispatch a device, or start
		// a new hardware permit after the carrier returned Leave.
		runtime.GC()
		before := machine
		for _, late := range [][16]uint64{
			{3, 13: 561},
			{carrier, 0, khi.Notify, 1, 1, 1, 1, 13: 562},
			{carrier, 0, khi.Leave, 2},
			{8, 0, 1, 42, 42, 1, 1},
		} {
			Dispatch(late[:])
			if late[0] == 0 || machine != before {
				t.Fatal("accepted retired carrier", late)
			}
		}
	}
	runtime.KeepAlive(payload)
	runtime.KeepAlive(mem)
	machine = vm{}
}
