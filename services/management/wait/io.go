package wait

import (
	"bytes"
	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
	"math"
	"slices"
	"sync"
)

type Kind uint8

const (
	PipeBytes Kind = iota + 1
	Stream
	Datagram
)

// Linux asm-generic flag values for the explicitly supported data view.
const (
	Peek     uint32 = 2
	Trunc    uint32 = 32
	DontWait uint32 = 64
	WaitAll  uint32 = 256
	NoSignal uint32 = 16384
)

type Message struct{ Bytes, Address []byte }
type Channel struct {
	mu               sync.Mutex
	kind             Kind
	opened           Ref
	capacity, atomic int
	readers, writers uint64
	head, tail       uint64
	data             []byte
	packets          []Message
	readQ, writeQ    []Op
}

// A channel is one ordered direction at the provider. A real stream
// adapter may fill or consume this queue without moving the TCP socket.
func NewChannel(kind Kind, opened Ref, capacity, atomic int) (*Channel, error) {
	if kind < PipeBytes || kind > Datagram || capacity <= 0 || !opened.ID.Valid() || kind == PipeBytes && (atomic <= 0 || atomic > capacity) || kind != PipeBytes && atomic != 0 {
		return nil, Invalid
	}
	return &Channel{kind: kind, opened: opened, capacity: capacity, atomic: atomic, readers: 1, writers: 1}, nil
}
func (q *Channel) CloseEnd(writer bool) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	count := &q.readers
	if writer {
		count = &q.writers
	}
	if *count == 0 {
		return Closed
	}
	*count--
	return nil
}
func (q *Channel) space() int { return q.capacity - int(q.tail-q.head) }
func (q *Channel) push(b, addr []byte) {
	if q.kind == Datagram {
		q.packets = append(q.packets, Message{bytes.Clone(b), bytes.Clone(addr)})
	} else {
		q.data = append(q.data, b...)
	}
	q.tail += uint64(len(b))
}
func (q *Channel) Offer(b, address []byte) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.writers == 0 || q.readers == 0 {
		return Closed
	}
	if q.kind != Datagram && len(address) != 0 || len(address) > math.MaxUint32 {
		return Invalid
	}
	if q.space() < len(b) || len(q.packets) >= q.capacity || len(q.writeQ) > 0 {
		return Full
	}
	q.push(b, address)
	return nil
}
func (q *Channel) consume(n int) {
	if q.kind == Datagram {
		q.packets[0] = Message{}
		q.packets = q.packets[1:]
	} else {
		q.data = q.data[n:]
	}
	q.head += uint64(n)
}

// Pop hands one buffered prefix to the actual stream sender or peer.
// It cannot jump ahead of an already registered receiver.
func (q *Channel) Pop(maxBytes int) (Message, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if maxBytes < 0 {
		return Message{}, Invalid
	}
	if len(q.readQ) > 0 {
		return Message{}, control.ErrAgain
	}
	if q.kind == Datagram {
		if len(q.packets) == 0 {
			return Message{}, control.ErrAgain
		}
		v := q.packets[0]
		if len(v.Bytes) > maxBytes {
			return Message{}, Exhausted
		}
		q.consume(len(v.Bytes))
		return v, nil
	}
	if len(q.data) == 0 {
		return Message{}, control.ErrAgain
	}
	v := bytes.Clone(q.data[:min(maxBytes, len(q.data))])
	q.consume(len(v))
	return Message{Bytes: v}, nil
}
func (q *Channel) PipeState(contents Ref) (m.Pipe, []byte, []Op, []Op, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.kind != PipeBytes || !contents.ID.Valid() {
		return m.Pipe{}, nil, nil, nil, Invalid
	}
	return m.Pipe{ReadEnds: q.readers, WriteEnds: q.writers, Capacity: uint64(q.capacity), Head: q.head, Tail: q.tail, Contents: contents}, bytes.Clone(q.data), slices.Clone(q.readQ), slices.Clone(q.writeQ), nil
}

type ioWork struct {
	provider                    *Channel
	effect, delivered, original uint64
	received, address           []byte
	consumed                    bool
}

// ValidateIO belongs in Grant.Check before submission. The Unix adapter
// separately verifies the actual FD and sockaddr for the configured ABI.
func (q *Channel) ValidateIO(c Command) error {
	if c.Protocol < Pipe || c.Protocol > Socket || (c.Protocol == Pipe) != (q.kind == PipeBytes) || c.Count > math.MaxInt {
		return Denied
	}
	allowed := DontWait
	if c.Method == 1 {
		allowed |= Peek
		if q.kind == Datagram {
			allowed |= Trunc
		} else {
			allowed |= WaitAll
		}
	} else {
		allowed |= NoSignal
	}
	if c.Flags & ^allowed != 0 || q.kind != Datagram && (len(c.Destination) != 0 || c.Capacity != 0) {
		return Unsupported
	}
	return nil
}

// IOStep advances exactly one existing request. A pending WAITALL retains
// the bytes taken before an interruption and never seeks into the stream.
func (t *Ticket) IOStep(q *Channel, now uint64, cancel bool) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.done {
		return nil
	}
	if q == nil {
		return Invalid
	}
	c := t.c
	if e := q.ValidateIO(c); e != nil {
		return e
	}
	x, ok := t.work.(*ioWork)
	q.mu.Lock()
	line := &q.readQ
	if c.Method == 2 {
		line = &q.writeQ
	}
	if !ok {
		x = &ioWork{provider: q}
		t.work = x
		*line = append(*line, c.Operation)
	} else if x.provider != q {
		q.mu.Unlock()
		return Conflict
	}
	timeout := t.expired(now) || c.Flags&DontWait != 0
	var result Result
	var outcome int32
	complete := false
	if cancel && x.effect == 0 {
		outcome = -13
		complete = true
	} else if (*line)[0] == c.Operation {
		if c.Method == 1 {
			result, complete = q.read(c, x, timeout || cancel)
		} else {
			result, complete = q.write(c, x)
		}
	}
	if !complete && timeout {
		result = failure(11)
		complete = true
	}
	if complete {
		*line = slices.DeleteFunc(*line, func(op Op) bool { return op == c.Operation })
	}
	q.mu.Unlock()
	if !complete {
		return control.ErrAgain
	}
	t.settle(result, outcome)
	return nil
}
func (q *Channel) write(c Command, x *ioWork) (Result, bool) {
	if c.Count == 0 && q.kind != Datagram {
		return Result{}, true
	}
	if q.readers == 0 {
		return failure(32), true
	}
	if q.writers == 0 {
		return failure(9), true
	}
	n := min(len(c.Payload), q.space())
	if q.kind == Datagram {
		if len(c.Payload) > q.capacity {
			return failure(90), true
		}
		if n < len(c.Payload) || len(q.packets) >= q.capacity {
			return Result{}, false
		}
	} else if n == 0 || q.kind == PipeBytes && len(c.Payload) <= q.atomic && n < len(c.Payload) {
		return Result{}, false
	}
	q.push(c.Payload[:n], c.Destination)
	x.effect = uint64(n)
	x.original = x.effect
	x.consumed = true
	return Result{Value: int64(n), Progress: x.effect}, true
}
func (q *Channel) read(c Command, x *ioWork, stop bool) (Result, bool) {
	if q.readers == 0 {
		return failure(9), true
	}
	r := Result{}
	if q.kind == Datagram {
		if len(q.packets) == 0 {
			return r, false
		}
		msg := q.packets[0]
		x.original = uint64(len(msg.Bytes))
		x.address = bytes.Clone(msg.Address)
		x.received = bytes.Clone(msg.Bytes[:min(int(c.Count), len(msg.Bytes))])
		if c.Flags&Peek == 0 {
			q.consume(len(msg.Bytes))
			x.consumed = true
		}
		if x.original > c.Count {
			r.Flags |= Truncated
		}
		if c.Capacity > 0 {
			n := min(uint32(len(msg.Address)), c.Capacity)
			if n < uint32(len(msg.Address)) {
				r.Flags |= AddressTruncated
			}
			r.Output = le.AppendUint32(le.AppendUint32(nil, uint32(len(msg.Address))), n)
			r.Output = append(r.Output, msg.Address[:n]...)
		}
	} else {
		if c.Count == 0 {
			return r, true
		}
		n := min(int(c.Count)-len(x.received), len(q.data))
		if c.Flags&Peek != 0 {
			n = min(int(c.Count), len(q.data))
			if c.Flags&WaitAll != 0 && n < int(c.Count) && q.writers > 0 && !stop {
				return r, false
			}
			x.received = bytes.Clone(q.data[:n])
		} else if n != 0 {
			x.received = append(x.received, q.data[:n]...)
			q.consume(n)
			x.consumed = true
		}
		x.effect = uint64(len(x.received))
		if x.effect == 0 {
			if q.writers > 0 {
				return r, false
			}
			r.Flags |= EOF
		} else if c.Flags&WaitAll != 0 && x.effect < c.Count && q.writers > 0 && !stop {
			return r, false
		}
	}
	x.effect = uint64(len(x.received))
	r.Progress = x.effect
	r.Value = int64(x.effect)
	if c.Flags&Trunc != 0 {
		r.Value = int64(x.original)
	}
	if c.Options&Dedicated != 0 {
		r.Data = x.received
	} else {
		r.Output = append(r.Output, x.received...)
	}
	return r, true
}

type IOState struct {
	Progress        m.Progress
	Original        uint64
	Address, Stable []byte
}

func (t *Ticket) IOState() (IOState, error) {
	t.mu.Lock()
	defer t.mu.Unlock()
	x, ok := t.work.(*ioWork)
	if !ok {
		return IOState{}, Invalid
	}
	c := t.c
	data := t.grant.Area.Object
	if c.Options&Dedicated != 0 {
		data = t.grant.Data.Object
	}
	s := m.ProgressPrefix{Operation: c.Operation, Opened: x.provider.opened, Data: data, Requested: c.Count, Effect: x.effect, Delivered: x.delivered}
	stable := x.received
	if c.Method == 2 {
		s.Flags |= 1
		stable = c.Payload[:x.effect]
	}
	if x.provider.kind == Datagram {
		s.Flags |= 2
	}
	if x.consumed {
		s.Flags |= 4
	}
	if c.Flags&Peek != 0 {
		s.Flags |= 8
	}
	if t.done && t.event.Outcome == 0 || !t.done && x.effect != 0 {
		s.Flags |= 16
	}
	return IOState{m.Progress{ProgressPrefix: s, Lengths: slices.Clone(c.Vectors)}, x.original, bytes.Clone(x.address), bytes.Clone(stable)}, nil
}

// CopyRead is only callable from Dispatch. write must revalidate the
// original mapping and report the number actually copied, even on error.
func (t *Ticket) CopyRead(write func(index int, offset uint64, data []byte) (int, error)) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.p.mu.Lock()
	allowed := t.delivering && t.event.Outcome == 0
	t.p.mu.Unlock()
	x, ok := t.work.(*ioWork)
	if !ok || !allowed || t.c.Method != 1 || write == nil {
		return Denied
	}
	start := uint64(0)
	for i, n := range t.c.Vectors {
		end := min(start+n, x.effect)
		if end > x.delivered {
			data := x.received[x.delivered:end]
			copied, err := write(i, x.delivered-start, bytes.Clone(data))
			if copied < 0 || copied > len(data) {
				return Invalid
			}
			x.delivered += uint64(copied)
			if err != nil {
				return err
			}
			if copied < len(data) {
				return control.ErrAgain
			}
		}
		start += n
		if x.delivered == x.effect {
			break
		}
	}
	return nil
}
