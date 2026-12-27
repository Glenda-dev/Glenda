package guest

import (
	"testing"
	"unsafe"
)

var testHeader = [8]uint64{0x010102464c457f, 0, 183<<16 | 3, 0x10100, 64, 0, 56 << 48, 3}

func TestInitialRuntime(t *testing.T) {
	va := uint64(uintptr(unsafe.Pointer(&testHeader)))
	p := [32]uint64{1: 1, 2: 2, 3: 3, 4: 1, 5: 8, 6: 1, 25: va, 26: 232, 27: va, 28: 232, 29: 0x28000, 30: 0x3810000}
	if !dispatch(&p) || p[16] != 64 || p[17] != 3 || p[19] != 0x400040 || p[20] != 0x410100 || p[22] != 0x2000040 || p[23] != 3<<32|3 {
		t.Fatal(p)
	}
	p[28]--
	if !dispatch(&p) || p[14] != 10 || p[16] != 0 || p[19] != 0 {
		t.Fatal(p)
	}
	p[6], p[2] = 2, 1
	if !dispatch(&p) || p[16] != 64 || p[17] != 1 || p[18] != 1 || p[21] != p[29] || p[22] != p[30] {
		t.Fatal(p)
	}
}
func TestNativeWrite(t *testing.T) {
	count := 0
	HostGate = func(g, h, m, a, b, c, d uint64) uint64 {
		if h == 0 && m == 18 {
			return 0
		}
		count++
		if g != 27 || h != 0 || m != 7 || a != 0x12345678abcd || b != 26 || c != 1 || d != 0 {
			t.Fatal(g, h, m, a, b, c, d)
		}
		return 26
	}
	defer func() { HostGate = nil }()
	p := [32]uint64{0: 27, 1: 1, 2: 2, 3: 3, 4: 2, 5: 28, 6: 5, 7: 0x5678abcd00000001, 8: 26<<32 | 0x1234}
	if !dispatch(&p) || p[14] != 0 || p[15] != 26 || count != 1 {
		t.Fatal(p)
	}
	p[5]--
	if !dispatch(&p) || p[14] != 22 || count != 1 {
		t.Fatal(p)
	}
}
func TestImageReceipt(t *testing.T) {
	runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
	task := uint64(7)
	currentLoad[task] = 0
	publish := 0
	HostGate = func(g, h, m, a, b, c, d uint64) uint64 {
		if m != 11 || a == 0 {
			t.Fatal(m, a)
		}
		publish++
		return 7
	}
	defer func() { HostGate = nil }()
	p := [32]uint64{1: task, 2: 1, 3: 17, 4: 2, 5: 32, 6: 1, 7: 9, 8: 1, 9: 17, 31: 9}
	dispatch(&p)
	id := p[15]
	if id == 0 || p[14] != 0 {
		t.Fatal(p)
	}
	dispatch(&p)
	if p[15] != id {
		t.Fatal(p)
	}
	p[9]++
	dispatch(&p)
	if p[14] != 11 {
		t.Fatal(p)
	}
	p[4], p[8], p[9] = 4, 2, id
	dispatch(&p)
	dispatch(&p)
	if p[15] != 7 || publish != 1 {
		t.Fatal(p, publish)
	}
}

func TestJoinReceipt(t *testing.T) {
	runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
	n := 0
	HostGate = func(g, h, m, a, b, c, d uint64) uint64 {
		n++
		if h != 0 || m != 32 || b != 48 || *(*[6]uint64)(residentPtr(a)) != ([6]uint64{42, 0x10003, 99, 5, 256, 13}) {
			t.Fatal("unexpected join block", m, b)
		}
		return 0
	}
	defer func() { HostGate = nil }()
	p := [32]uint64{1: 13, 2: 2, 3: 1, 4: 6, 5: 60, 6: 2, 7: 99, 8: 5, 9: 0x10003, 10: 7, 11: 256, 12: 42<<32 | 96, 31: 99}
	for i := 0; i < 2; i++ {
		if !dispatch(&p) || p[14] != 0 || n != 1 {
			t.Fatal(p, n)
		}
	}
	p[12] += 1 << 32
	if !dispatch(&p) || p[14] != 11 || n != 1 {
		t.Fatal(p)
	}
	p[8]++
	p[5]--
	if !dispatch(&p) || p[14] != 1 || n != 1 {
		t.Fatal(p)
	}
}

func TestAdmissionExhaustion(t *testing.T) {
	defer func() { runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}; HostGate = nil }()
	for i := range runtimeHistory {
		runtimeHistory[i] = runtimeReceipt{task: 1, image: 1, epoch: 12, sequence: uint64(i + 1)}
	}
	calls := 0
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		calls++
		if op != 13 {
			t.Fatal("non-prepare call", op)
		}
		return ^uint64(11)
	}
	p := [32]uint64{1: 1, 2: 1, 3: 1, 4: 2, 5: 64, 6: 2, 7: 12, 8: 900, 9: 0x400000, 10: 0x500000, 11: 0x1000000, 12: 8192, 13: 2 << 32, 31: 12}
	if !dispatch(&p) || p[14] != 5 || calls != 0 {
		t.Fatal(p, calls)
	}
	// An admission failure before allocation has no receipt. A failed TLS
	// preparation, in contrast, is replayable and never starts a thread.
	runtimeHistory[0] = runtimeReceipt{}
	for i := 0; i < 2; i++ {
		if !dispatch(&p) || p[14] != 5 || p[15] != 0 || p[16] != 0 || calls != 1 {
			t.Fatal(p, calls)
		}
	}
	p[7] = 13
	if !dispatch(&p) || p[14] != 2 || calls != 1 {
		t.Fatal("foreign epoch", p)
	}
}

func TestClockSleep(t *testing.T) {
	defer func() { HostGate = nil }()
	value := [2]uint64{2, 17}
	sleeps := 0
	HostGate = func(g, h, m, a, b, c, d uint64) uint64 {
		if h != 0 {
			t.Fatal("unbound provider")
		}
		if m == 1 && a == 0x405008 && c == 16 {
			*(*[2]uint64)(residentPtr(b)) = value
			return 0
		}
		if m == 23 && a == ^uint64(0) && b == 2000000017 && c == 0x405028 && d == 3 {
			sleeps++
			return 0
		}
		t.Fatal(m, a, b, c, d)
		return 0
	}
	p := [32]uint64{1: 1, 2: 1, 3: 1, 4: 3, 5: 36, 6: 4, 7: 1<<32 | 1, 8: 0x405008, 9: 0x405028, 10: 1}
	if !dispatch(&p) || p[14] != 0 || sleeps != 1 {
		t.Fatal(p)
	}
	value[1] = 1000000000
	if !dispatch(&p) || p[14] != 22 || sleeps != 1 {
		t.Fatal(p)
	}
	p[10] = 0
	if !dispatch(&p) || p[14] != 22 || sleeps != 1 {
		t.Fatal(p)
	}
}

func TestReceiptPrefixAndHoles(t *testing.T) {
	runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
	receiptFloors = [65]receiptFloor{}
	defer func() {
		runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
		receiptFloors = [65]receiptFloor{}
		HostGate = nil
	}()
	calls := 0
	HostGate = func(g, h, op, a, b, c, d uint64) uint64 {
		if op != 14 {
			t.Fatal(op)
		}
		calls++
		return 0
	}
	p := [32]uint64{1: 1, 2: 1, 3: 1, 4: 3, 5: 32, 6: 2, 7: 17, 9: 66, 31: 17}
	send := func(n, want uint64) {
		t.Helper()
		p[8] = n
		if !dispatch(&p) || p[14] != want {
			t.Fatalf("serial %d got %d want %d", n, p[14], want)
		}
	}
	// Simulate two callers arriving out of order. Never cover an unknown
	// sequence by moving the rejection floor to the highest observation.
	for i := uint64(2); i <= 512; i++ {
		send(i, 0)
	}
	send(1, 0)
	for i := uint64(513); i <= 2048; i++ {
		send(i, 0)
	}
	send(1, 3)
	send(1536, 3)
	send(1537, 0)
	p[9]++
	send(1537, 11)
	if calls != 2048 {
		t.Fatal(calls)
	}
	runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
	receiptFloors = [65]receiptFloor{}
	for i := uint64(2); i <= 513; i++ {
		send(i, 0)
	}
	send(514, 5)
	if receiptFloors[1].through != 0 || calls != 2560 {
		t.Fatal(calls)
	}
}
func TestPinnedReceiptPair(t *testing.T) {
	defer func() { runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}; receiptFloors = [65]receiptFloor{} }()
	runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
	receiptFloors = [65]receiptFloor{1: {image: 1, epoch: 7}}
	join := runtimeReceipt{task: 1, image: 1, epoch: 7, sequence: 1, op: 6, pinned: true, request: [8]uint64{2, 7, 1, 0x10003}}
	take := runtimeReceipt{task: 1, image: 1, epoch: 7, sequence: 2, op: 1, pinned: true, request: [8]uint64{0x10003, 7, 2}, result: [11]uint64{3: 8, 5: 7, 6: 1}}
	runtimeHistory[0], runtimeHistory[1] = join, take
	p := [32]uint64{1: 1, 3: 1, 6: 0x10003, 7: 7, 31: 7}
	acknowledgeClaim(&p, 7)
	if reserveReceipt(&p) != len(runtimeHistory) {
		t.Fatal("unacknowledged result evicted")
	}
	acknowledgeClaim(&p, 8)
	if reserveReceipt(&p) != 0 || reserveReceipt(&p) != 1 {
		t.Fatal("acknowledged result still pinned")
	}
}

func TestDeferredFactoryNotPublished(t *testing.T) {
	const epoch = 2<<56 | 1
	packet := [32]uint64{1: 3, 2: 3, 3: 1, 4: 1, 5: 28, 6: 48, 7: epoch, 8: 4, 9: 1, 31: epoch}
	for _, tc := range []struct {
		i           int
		value, want uint64
	}{{5, 12, 1}, {7, epoch + 1, 1}, {8, 0, 1}, {9, 0, 1}, {9, 1, 4}} {
		q := packet
		q[tc.i] = tc.value
		if !dispatch(&q) || q[14] != tc.want || q[15] != 0 || q[16] != 0 {
			t.Fatal("invalid unpublished factory response", tc, q)
		}
	}
}

var testExec = [8]uint64{0x010102464c457f, 0, 183<<16 | 2, 0x401100, 64, 0, 56 << 48, 3}

func TestStaticRuntime(t *testing.T) {
	va := uint64(uintptr(unsafe.Pointer(&testExec)))
	dso := uint64(uintptr(unsafe.Pointer(&testHeader)))
	p := [32]uint64{1: 1, 2: 1, 3: 3, 4: 1, 5: 8, 6: 1, 25: va, 26: 232}
	if !dispatch(&p) || p[16] != 64 || p[17] != 3 || p[18] != 0 || p[19] != 0x400040 || p[20] != 0x401100 ||
		p[21] != 0 || p[22] != 0 || p[23] != 3 || p[24] != 0 {
		t.Fatal(p)
	}
	for _, pair := range [][3]uint64{{va, dso, 232}, {va, dso, 0}, {va, 0, 232}, {dso, 0, 0}} {
		p[25], p[27], p[28] = pair[0], pair[1], pair[2]
		if !dispatch(&p) || p[14] != 10 || p[16] != 0 || p[19] != 0 {
			t.Fatal("mixed image profile", p)
		}
	}
}

func TestDepartureControl(t *testing.T) {
	runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
	receiptFloors = [65]receiptFloor{}
	defer func() {
		runtimeHistory = [len(runtimeHistory)]runtimeReceipt{}
		receiptFloors = [65]receiptFloor{}
		HostGate = nil
	}()
	const epoch = 2<<56 | 5
	receiptFloors[3] = receiptFloor{image: 5, epoch: epoch}
	p := [32]uint64{0: 5, 1: 3, 2: 67, 3: 5, 4: 6, 5: 60, 6: 2, 7: epoch, 8: 1, 9: 0x10003, 10: 7, 11: 256, 12: 42<<32 | 96, 31: epoch}
	calls := 0
	HostGate = func(g, h, m, a, b, c, d uint64) uint64 { calls++; return 0 }
	dispatch(&p)
	h := &runtimeHistory[len(runtimeHistory)-1]
	if !h.pinned || calls != 1 {
		t.Fatal("missing join")
	}
	p[2] = 3
	dispatch(&p)
	if p[14] != 11 || calls != 1 {
		t.Fatal("wrong owner replay")
	}
	p[2] = 67
	lifecycle := [32]uint64{3, 67, 5, epoch}
	invoke := func(n uint64) uint64 { return Entry(n, uint64(uintptr(unsafe.Pointer(&lifecycle)))) }
	if invoke(32) == 0 || invoke(3) == 0 || !h.pinned {
		t.Fatal("ordinary request selected lifecycle")
	}
	lifecycle[2], lifecycle[3] = 4, epoch-1
	if invoke(4) == 0 || !h.pinned {
		t.Fatal("stale image")
	}
	lifecycle[2] = 5
	if invoke(4) == 0 || !h.pinned {
		t.Fatal("wrong client epoch")
	}
	lifecycle[3], lifecycle[1] = epoch, 3
	if invoke(4) != 0 || !h.pinned {
		t.Fatal("old thread touched current slot")
	}
	lifecycle[1] = 67
	if invoke(4) != 0 || invoke(4) != 0 || h.pinned {
		t.Fatal("owner release")
	}
	dispatch(&p)
	if p[14] != 3 || calls != 1 || reserveReceipt(&p) != len(runtimeHistory)-1 {
		t.Fatal("late replay, double completion or pinned receipt")
	}
}
