package rnic

import (
	"runtime"
	"sync/atomic"
	"syscall"
	"time"

	"glenda/services/network/portal"
)

const noticeV1 = 0x31514352 // RCQ1 at BAR offset 24

// One producer (the adapter) and one consumer per QP. RX and TX use
// independent sequence counters. STORE ack transfers the slot back to
// the device. This record lives 256 bytes into the command page.
type notice struct {
	rx, ack, tx, fault uint64
	slot, length       uint64
}

// Self has no loopback queue. Its two 320 KiB slices hold ten registered
// receive buffers. Each peer owns three control and two business slots.
// Only computed, local subranges are used as sources of received bytes.
func (d *Device) receiveRing(i int) []byte {
	self := int(d.node-1) * 2
	start := block + self*stride
	if i/2 > int(d.node)-1 {
		i -= 2
	}
	start += (i / 2) * 5 * portal.MaxFrame
	n := 3
	if i%2 != 0 {
		start += 3 * portal.MaxFrame
		n = 2
	}
	return d.bar[start : start+n*portal.MaxFrame : start+n*portal.MaxFrame]
}

// Both completion paths hold mu while inspecting shared memory, including
// the lifetime check. A closed queue must never touch a replacement QP.
func (q *Queue) liveNotice() error {
	if q.failed || q.closed.Load() {
		return portal.ErrClosed
	}
	if atomic.LoadUint64(&q.cq.fault) != 0 {
		q.failed = true
		return portal.ErrUnknown
	}
	return nil
}

func (q *Queue) completion(dst []byte) (int, error) {
	if err := q.liveNotice(); err != nil {
		return 0, err
	}
	n := atomic.LoadUint64(&q.cq.rx)
	if n == q.rx {
		return 0, syscall.EAGAIN
	}
	slot, length := q.cq.slot, q.cq.length
	if n == 0 || n != q.rx+1 || atomic.LoadUint64(&q.cq.ack) != q.rx ||
		slot == 0 || slot > uint64(len(q.ring)/portal.MaxFrame) ||
		length < portal.HeaderSize || length > portal.MaxFrame || length > uint64(len(dst)) {
		q.failed = true
		return 0, portal.ErrProtocol
	}
	pos := (slot - 1) * portal.MaxFrame
	copy(dst, q.ring[pos:pos+length])
	q.rx = n
	atomic.StoreUint64(&q.cq.ack, n)
	return int(length), nil
}

func (q *Queue) sendComplete(deadline time.Time) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if err := q.liveNotice(); err != nil {
		return err
	}
	n := atomic.LoadUint64(&q.cq.tx)
	switch {
	case n == q.tx && time.Now().Before(deadline):
		return syscall.EAGAIN
	case n == 0 || n != q.tx+1:
		q.failed = true
		return portal.ErrUnknown
	}
	q.tx = n
	return nil
}

func (q *Queue) waitSend() error {
	deadline := time.Now().Add(30 * time.Second)
	for {
		if err := q.sendComplete(deadline); err != syscall.EAGAIN {
			return err
		}
		runtime.Gosched()
	}
}
