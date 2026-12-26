// Package flowtest checks progress on the control lane while the receiver
// deliberately stalls both negotiated business credits in the cuts workload.
package flowtest

import (
	"encoding/binary"

	c "glenda/services/management/control"
	w "glenda/services/management/wait"
	"glenda/services/network/portal"
)

var le = binary.LittleEndian

const namespace uint64 = 0x5800_0000_0000_0000

func op(epoch, serial uint64) portal.Op { return portal.Op{Epoch: epoch, Serial: namespace + serial} }
func ref(epoch, serial uint64) w.Ref {
	return w.Ref{ID: c.ID{Issuer: epoch, Serial: namespace + serial}}
}

type consumer struct {
	port    *w.Port
	session w.Session
	queue   *w.Channel
	read    *w.Ticket
	area    [121]byte
	take    w.Op
	claim   uint64
	result  []byte
	acked   bool
}

// The accepted work is a one-byte native W3 read on C. A holds a separate
// session for the capacity-one Port and cannot inspect C's writable memory.
func (p *consumer) arm(a, target portal.Peer) error {
	p.session = w.Session{Ref: ref(a.Boot, 10), Generation: 1}
	p.take = w.Op(op(a.Boot, 2))
	var err error
	p.port, err = w.NewPort(ref(target.Boot, 11), p.session, 1)
	if err != nil {
		return err
	}
	p.queue, err = w.NewChannel(w.PipeBytes, ref(target.Boot, 12), 4096, 4096)
	if err != nil {
		return err
	}
	var b [64]byte
	read := w.Op(op(target.Boot, 13))
	for i, v := range []uint64{8, read.Epoch, read.Serial, 10, 12} {
		le.PutUint64(b[i*8:], v)
	}
	le.PutUint32(b[48:], uint32(len(p.area)))
	le.PutUint32(b[52:], 3)
	le.PutUint64(b[56:], 1)
	le.PutUint32(p.area[24:], 24)
	le.PutUint32(p.area[28:], 1)
	le.PutUint32(p.area[100:], 1)
	le.PutUint64(p.area[112:], 1)
	g := w.Grant{
		Route: w.Route{Thread: ref(target.Boot, 14), At: w.Peer(target), Run: 1, Generation: 1},
		Area:  w.Region{Object: ref(target.Boot, 15), Generation: 1, Bytes: p.area[:]},
		Check: func(q w.Command) error {
			if q.Operation != read || q.Target != 8 || q.Memory != 12 || q.Port != 10 || q.FD != 3 || q.Count != 1 {
				return w.Denied
			}
			return p.queue.ValidateIO(q)
		},
		// IOStep is the sole writer to this local, private area.
		Drain: func() error { return nil },
	}
	var fresh bool
	p.read, fresh, err = p.port.Submit(w.Pipe, 1, b[:], g, 1)
	if err != nil || !fresh {
		return c.ErrInvalid
	}
	if err = p.read.IOStep(p.queue, 1, false); err != c.ErrAgain {
		return c.ErrInvalid
	}
	_, _, err = p.port.Take(p.session, p.take, 1)
	if err != c.ErrAgain {
		return c.ErrInvalid
	}
	return nil
}

func (p *consumer) complete() error {
	if err := p.queue.Offer([]byte{0x58}, nil); err != nil {
		return err
	}
	if err := p.read.IOStep(p.queue, 2, false); err != nil {
		return err
	}
	id, events, err := p.port.Take(p.session, p.take, 1)
	if err != nil || len(events) != 1 || id == 0 || p.area[120] != 0x58 || le.Uint64(p.area[64:]) != 1 {
		return c.ErrInvalid
	}
	p.claim = id
	saved, err := p.port.Save(p.session, id, 0)
	if err != nil || saved.Event != events[0] {
		return c.ErrDenied
	}
	// Single from interfaces/event/event.idl, including the original W3 Op.
	e := events[0]
	b := make([]byte, 64)
	le.PutUint64(b, id)
	le.PutUint32(b[8:], 1)
	le.PutUint64(b[16:], e.Operation.Epoch)
	le.PutUint64(b[24:], e.Operation.Serial)
	le.PutUint64(b[32:], e.Label)
	le.PutUint16(b[40:], e.Kind)
	le.PutUint16(b[42:], e.Flags)
	le.PutUint32(b[44:], uint32(e.Outcome))
	le.PutUint64(b[48:], e.Value)
	le.PutUint64(b[56:], e.Reference)
	p.result, err = (portal.Result{Payload: b}).MarshalBinary()
	return err
}

func (p *consumer) ack(id uint64) ([]byte, int32) {
	r := portal.Result{}
	switch err := p.port.Ack(p.session, p.take, id); err {
	case w.Stale:
		r.Business = 3
	case nil:
		p.acked = true
	default:
		return nil, -5
	}
	b, err := r.MarshalBinary()
	if err != nil {
		return nil, -7
	}
	return b, 0
}
