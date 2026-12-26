package guest

import (
	"testing"
	"unsafe"
)

func TestGrant(t *testing.T) {
	p := new(page)
	call := func(op, a, b, c, d uint64) uint64 {
		p.header[4], p.header[5], p.header[6], p.header[7] = a, b, c, d
		return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
	}
	const ref = 1<<10 | 15<<5 | 19
	if call(1, 1, 42, 0, 0) != 0 || call(3, 1, 42, ref, 15) != stale || call(2, 1, 42, ref, 16) != stale || call(2, 1, 42, ref+32, 16) != denied {
		t.Fatal("unapproved grant")
	}
	if call(2, 1, 42, ref, 15) != ref || call(4, 1, 42, ref, 15) != stale {
		t.Fatal("early publish")
	}
	for i := 0; i < 2; i++ {
		if call(3, 1, 42, ref, 15) != ref || call(4, 1, 42, ref, 15) != 1<<1|1<<2|1<<3|1<<5 {
			t.Fatal("unexpected net rights")
		}
	}
	if call(6, 1, 43, 0, 0) != stale || call(5, 1, 42, ref, 15) != 0 || call(2, 1, 42, ref, 15) != stale || call(3, 1, 42, ref, 15) != stale {
		t.Fatal("revived closed session")
	}
	if call(6, 1, 42, 0, 0) != 0 || call(1, 2, 42, 0, 0) != 0 || call(2, 2, 42, ref, 15) != stale || call(2, 2, 42, ref+1024, 15) != ref+1024 {
		t.Fatal("generation rollover")
	}
}

func TestAsyncRoles(t *testing.T) {
	for consumer := uint64(1); consumer <= 24; consumer++ {
		if (policy(8, consumer)&(1<<27) != 0) != (consumer == 16) {
			t.Fatal("locked memory accounting authority", consumer)
		}
		if (policy(8, consumer)&(1<<22) != 0) != (consumer == 16) {
			t.Fatal("parent death signal authority", consumer)
		}
		if (policy(8, consumer)&(1<<25) != 0) != (consumer == 16) || (policy(8, consumer)&(1<<26) != 0) != (consumer == 24) {
			t.Fatal("process name authority", consumer)
		}
		if (policy(8, consumer)&(1<<24) != 0) != (consumer == 16) {
			t.Fatal("nice adjustment authority", consumer)
		}
		if (policy(8, consumer)&(1<<23) != 0) != (consumer == 16) {
			t.Fatal("dump policy authority", consumer)
		}
		if (policy(8, consumer)&(1<<20) != 0) != (consumer == 9) {
			t.Fatal("SIGIO notification authority", consumer)
		}
		if (policy(8, consumer)&(1<<21) != 0) != (consumer == 9) || (policy(9, consumer)&(1<<59) != 0) != (consumer == 16) {
			t.Fatal("signalfd read and creation authority", consumer)
		}
		if (policy(9, consumer)&(1<<61) != 0) != (consumer == 16) || (policy(13, consumer)&(1<<23) != 0) != (consumer == 16) {
			t.Fatal("pathname or peer credential authority", consumer)
		}
		if (policy(10, consumer)&(1<<16) != 0) != (consumer == 9) || (policy(9, consumer)&(1<<22) != 0) != (consumer == 16) {
			t.Fatal("controlling terminal hangup authority", consumer)
		}
		if (policy(9, consumer)&(1<<62) != 0) != (consumer == 16) {
			t.Fatal("transfer authority", consumer)
		}
		if got := policy(11, consumer); consumer == 9 && got != through(10) || consumer != 9 && got != 0 {
			t.Fatal("pipe authority", consumer, got)
		}
		if (policy(9, consumer)&(1<<58) != 0) != (consumer == 16) {
			t.Fatal("stream send authority", consumer)
		}
	}
	if policy(8, 9)&(1<<11) != 0 || policy(9, 16)&(1<<63) != 0 || policy(8, 9)&(1<<12) != 0 {
		t.Fatal("extra method")
	}
}
