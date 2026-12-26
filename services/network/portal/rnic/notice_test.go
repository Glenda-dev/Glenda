package rnic

import (
	"bytes"
	"errors"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
	"unsafe"

	"glenda/services/network/portal"
)

func TestCompletionRingPartition(t *testing.T) {
	if unsafe.Sizeof(notice{}) != 48 {
		t.Fatal("BAR ABI changed")
	}
	for self := uint64(1); self <= 3; self++ {
		d := Device{node: self, bar: make([]byte, Size)}
		start := block + int(self-1)*2*stride
		n := 0
		for i := 0; i < 6; i++ {
			if i/2 == int(self-1) {
				continue
			}
			buf := d.receiveRing(i)
			if len(buf) != (3-i%2)*portal.MaxFrame || cap(buf) != len(buf) || &buf[0] != &d.bar[start+n] {
				t.Fatal("overlapping receive ring", self, i, n)
			}
			n += len(buf)
		}
		if n != 2*stride {
			t.Fatal("incomplete receive partition", self, n)
		}
	}
}

func noticeQueue() *Queue {
	return &Queue{cq: &notice{slot: 2, length: portal.HeaderSize}, ring: make([]byte, 2*portal.MaxFrame)}
}

func TestOrderedNotices(t *testing.T) {
	q := noticeQueue()
	dst := make([]byte, portal.MaxFrame)
	if _, err := q.next(dst); !errors.Is(err, syscall.EAGAIN) {
		t.Fatal(err)
	}
	for i := uint64(1); i <= 1024; i++ {
		q.cq.slot = 2 - i%2
		at := int(q.cq.slot-1) * portal.MaxFrame
		q.ring[at] = byte(i)
		atomic.StoreUint64(&q.cq.rx, i)
		n, e := q.next(dst)
		if n != portal.HeaderSize || e != nil || q.cq.ack != i || dst[0] != byte(i) {
			t.Fatal(i, n, e)
		}
		q.ring[at] = 0
		if dst[0] != byte(i) {
			t.Fatal("application borrowed recycled slot")
		}
		if _, err := q.next(dst); !errors.Is(err, syscall.EAGAIN) {
			t.Fatal("replayed completion", err)
		}
		atomic.StoreUint64(&q.cq.tx, i)
		if err := q.sendComplete(time.Time{}); err != nil {
			t.Fatal(err)
		}
	}
	q.closed.Store(true)
	q.cq = nil // any further BAR inspection is a lifetime error
	if _, e := q.next(dst); e != portal.ErrClosed {
		t.Fatal(e)
	}
	if e := q.sendComplete(time.Time{}); e != portal.ErrClosed {
		t.Fatal(e)
	}
}

func TestRejectDamagedNotices(t *testing.T) {
	for name, change := range map[string]func(*notice){
		"future-sequence": func(n *notice) { n.rx++ },
		"wrong-ack":       func(n *notice) { n.ack++ },
		"zero-slot":       func(n *notice) { n.slot = 0 },
		"wrong-lane":      func(n *notice) { n.slot = 3 },
		"short":           func(n *notice) { n.length-- },
		"oversize":        func(n *notice) { n.length = portal.MaxFrame + 1 },
		"device-fault":    func(n *notice) { n.fault = 1 },
	} {
		t.Run(name, func(t *testing.T) {
			q := noticeQueue()
			q.cq.rx = 1
			change(q.cq)
			ack := q.cq.ack
			dst := bytes.Repeat([]byte{0x51}, portal.MaxFrame)
			if n, e := q.next(dst); n != 0 || e == nil || !q.failed || q.cq.ack != ack || dst[0] != 0x51 {
				t.Fatal(n, e)
			}
			if _, e := q.next(dst); e != portal.ErrClosed {
				t.Fatal(e)
			}
		})
	}
	for _, seq := range []uint64{0, 2} {
		q := noticeQueue()
		q.cq.tx = seq
		if err := q.sendComplete(time.Time{}); err != portal.ErrUnknown || !q.failed {
			t.Fatal(seq, err)
		}
	}
}
