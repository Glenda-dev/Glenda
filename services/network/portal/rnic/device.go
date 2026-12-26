// Package rnic is the guest-side Portal adapter for the RNIC1 shared BAR.
// The caller must supply a dedicated, pre-authorized mapping. Every transmit,
// receive and data operation goes through the device command queue.
package rnic

import (
	"context"
	"encoding/binary"
	"errors"
	"runtime"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
	"unsafe"

	"glenda/services/network/portal"
)

const (
	Size     = 0x200000
	magic    = 0x3143494e52
	stride   = 0x50000
	block    = 0x20000
	capacity = 0x30000
)
const (
	connect = 1 + iota
	arm
	_
	receive
	regWrite
	regRead
	deregister
	write
	read
	closeQueue
	repost
	postSend
	pollSend
	armNotice
)

type Device struct {
	bar  []byte
	node uint64
	used [6]atomic.Bool
}

func New(bar []byte, local uint64) (*Device, error) {
	if len(bar) != Size || uintptr(unsafe.Pointer(&bar[0]))&7 != 0 || local < 1 || local > 3 || binary.LittleEndian.Uint64(bar) != magic || binary.LittleEndian.Uint64(bar[8:]) != local || binary.LittleEndian.Uint64(bar[16:]) != Size {
		return nil, portal.ErrDenied
	}
	return &Device{bar: bar, node: local}, nil
}

var _ portal.RCDevice = (*Device)(nil)

type Queue struct {
	dev           *Device
	index         int
	words         *[20]uint64
	data          []byte
	cq            *notice
	ring          []byte
	rx, tx        uint64
	local, remote uint32
	mu            sync.Mutex
	send          sync.Mutex
	memory        sync.Mutex
	region        *Region
	armed, closed atomic.Bool
	failed        bool
	frames        chan []byte
	free          chan []byte
	stop          chan struct{}
	once          sync.Once
	err           error
}

func (d *Device) Connect(ctx context.Context, peer portal.Peer, lane uint8, client bool, link [32]byte, slots int) (portal.QueuePair, error) {
	if peer.Node == 0 || peer.Node > 3 || peer.Node == d.node || peer.Boot == 0 || client != (d.node < peer.Node) || lane < 1 || lane > 2 || slots < 1 || slots > 32 {
		return nil, portal.ErrDenied
	}
	i := int(2*(peer.Node-1) + uint64(lane-1))
	if !d.used[i].CompareAndSwap(false, true) {
		return nil, portal.ErrDuplicate
	}
	q := &Queue{dev: d, index: i, words: (*[20]uint64)(unsafe.Pointer(&d.bar[0x1000+i*4096])), data: d.bar[block+i*stride : block+(i+1)*stride], frames: make(chan []byte, slots), free: make(chan []byte, slots), stop: make(chan struct{})}
	if binary.LittleEndian.Uint64(d.bar[24:]) == noticeV1 {
		q.cq = (*notice)(unsafe.Pointer(&d.bar[0x1000+i*4096+0x100]))
		q.ring = d.receiveRing(i)
	}
	for n := 0; n < slots; n++ {
		q.free <- make([]byte, portal.MaxFrame)
	}
	q.mu.Lock()
	for j := 0; j < 4; j++ {
		q.words[12+j] = binary.LittleEndian.Uint64(link[8*j:])
	}
	e := q.command(ctx, connect)
	if e == nil {
		for j := 12; j < 16; j++ {
			q.words[j] = 0
		}
		if q.words[8] == 0 || q.words[8] > 0xffffff || q.words[9] == 0 || q.words[9] > 0xffffff {
			e = portal.ErrProtocol
		}
		q.local, q.remote = uint32(q.words[8]), uint32(q.words[9])
	}
	q.mu.Unlock()
	if e != nil {
		q.Close()
		return nil, e
	}
	return q, nil
}
func (q *Queue) Numbers() (uint32, uint32) { return q.local, q.remote }
func (q *Queue) Arm() error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.armed.Load() {
		return portal.ErrProtocol
	}
	op := uint64(arm)
	if q.cq != nil {
		op = armNotice
	}
	if e := q.command(context.Background(), op); e != nil {
		return e
	}
	q.armed.Store(true)
	go q.pump()
	return nil
}

// command holds mu from argument setup through result consumption. A lost
// completion poisons this mapping, so the BAR is never reused as drained.
func (q *Queue) command(ctx context.Context, op uint64) error {
	if q.failed || q.closed.Load() && op != closeQueue {
		return portal.ErrClosed
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	n := atomic.LoadUint64(&q.words[0])
	if n == ^uint64(0) || atomic.LoadUint64(&q.words[1]) != n {
		q.failed = true
		return portal.ErrUnknown
	}
	q.words[3] = op
	atomic.StoreUint64(&q.words[0], n+1)
	end := time.Now().Add(30 * time.Second)
	for atomic.LoadUint64(&q.words[1]) != n+1 {
		if ctx.Err() != nil || time.Now().After(end) {
			q.failed = true
			return portal.ErrUnknown
		}
		runtime.Gosched()
	}
	status := int64(q.words[2])
	if status < 0 && status >= -4095 {
		return syscall.Errno(-status)
	}
	if status != 0 {
		return portal.ErrProtocol
	}
	return nil
}
func (q *Queue) sendStep(op uint64, b []byte) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.closed.Load() || q.failed {
		return portal.ErrClosed
	}
	if op == postSend {
		copy(q.data[:portal.MaxFrame], b)
		q.words[4] = uint64(len(b))
	}
	return q.command(context.Background(), op)
}
func (q *Queue) Send(b []byte) error {
	if !q.armed.Load() || len(b) < portal.HeaderSize || len(b) > portal.MaxFrame {
		return portal.ErrProtocol
	}
	q.send.Lock()
	defer q.send.Unlock()
	if q.closed.Load() {
		return portal.ErrClosed
	}
	if e := q.sendStep(postSend, b); e != nil {
		return e
	}
	if q.cq != nil {
		return q.waitSend()
	}
	for {
		e := q.sendStep(pollSend, nil)
		if e != syscall.EAGAIN {
			return e
		}
		runtime.Gosched()
	}
}
func (q *Queue) next(dst []byte) (int, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.cq != nil {
		return q.completion(dst)
	}
	if err := q.command(context.Background(), receive); err != nil {
		return 0, err
	}
	n := q.words[4]
	if n < portal.HeaderSize || n > portal.MaxFrame {
		return 0, portal.ErrProtocol
	}
	copy(dst, q.data[portal.MaxFrame:portal.MaxFrame+n])
	return int(n), q.command(context.Background(), repost)
}
func (q *Queue) pump() {
	defer close(q.frames)
	for {
		var buf []byte
		select {
		case <-q.stop:
			return
		case buf = <-q.free:
		}
		for {
			n, err := q.next(buf)
			if err == syscall.EAGAIN {
				runtime.Gosched()
				continue
			}
			if err != nil {
				return
			}
			select {
			case <-q.stop:
				return
			case q.frames <- buf[:n]:
			}
			break
		}
	}
}
func (q *Queue) Receive() ([]byte, error) {
	select {
	case <-q.stop:
		return nil, portal.ErrClosed
	case frame, ok := <-q.frames:
		if !ok {
			return nil, portal.ErrUnknown
		}
		b := append([]byte(nil), frame...)
		q.free <- frame[:cap(frame)]
		return b, nil
	}
}
func (q *Queue) Close() error {
	q.once.Do(func() {
		q.closed.Store(true)
		close(q.stop)
		q.mu.Lock()
		defer q.mu.Unlock()
		q.err = q.command(context.Background(), closeQueue)
		if q.err == nil {
			q.dev.used[q.index].Store(false)
		} else {
			q.err = errors.Join(portal.ErrUnknown, q.err)
		}
	})
	return q.err
}
