package asyncfile

import (
	"bytes"
	"encoding/binary"
	"slices"

	"glenda/services/management/control"
	"glenda/services/management/control/migration"
)

// slotImage is the event service's one-slot state format. It contains no
// process-local selectors, lease, user address or transferable session key.
// The service only exports a fully drained read after consumer revocation.
// Other cuts are refused, including pending writes and unknown outcomes.
const portSchema = "glenda.event.PortState@1.0.0"

type slotImage struct {
	Magic                                          [4]byte
	Version                                        uint32
	Plan                                           migration.Plan
	Port, Memory                                   control.Ref
	OwnerGen, ClientEpoch, BufferGen, Offset, Size uint64
	Capacity, Reserved, Queued, Claimed            uint32
	Revoked, Session                               control.Ref
	RevokedGen, SessionGen                         uint64
	Read, FirstTake, SecondTake                    control.Op
	Phase                                          uint32
	Flags                                          uint32
	Event                                          [48]byte
	Drained                                        [64]byte
	Current                                        [64]byte
}

func (h *Handoff) baseImage() slotImage {
	e := h.e
	return slotImage{Magic: [4]byte{'G', 'E', 'P', '1'}, Version: 1, Plan: h.plan, Port: h.root, Memory: h.memory,
		OwnerGen: 1, ClientEpoch: e.cfg.Epoch, BufferGen: 1, Offset: 4096, Size: 65536, Capacity: 1, Phase: 3,
		Revoked: control.Ref{ID: h.root.ID, Sub: 1}, Session: control.Ref{ID: h.root.ID, Sub: 2},
		RevokedGen: 1, SessionGen: 1, Read: control.Op(e.operation(2)), FirstTake: control.Op(e.operation(3))}
}
func takeInput(handle uint64, op control.Op) []byte {
	b, _ := binary.Append(nil, le, [6]uint64{handle, op.Epoch, op.Serial, 0, 0, 48})
	return b
}
func (s slotImage) validate(base slotImage) bool {
	if s.Event == ([48]byte{}) || le.Uint64(s.Event[:]) != base.Read.Epoch || le.Uint64(s.Event[8:]) != base.Read.Serial || le.Uint64(s.Event[16:]) != 0 || le.Uint32(s.Event[24:]) != 1 || le.Uint64(s.Event[32:]) > base.Size || le.Uint64(s.Event[40:]) != 0 {
		return false
	}
	base.Event = s.Event
	le.PutUint64(base.Drained[:], 1)
	le.PutUint32(base.Drained[8:], 1)
	copy(base.Drained[16:], s.Event[:])
	if s.Claimed == 1 {
		base.Claimed = 1
		base.SecondTake = control.Op{Epoch: base.ClientEpoch, Serial: 5}
		base.Current = base.Drained
		le.PutUint64(base.Current[:], 2)
		le.PutUint16(base.Current[42:], 1)
	} else {
		base.Queued = 1
	}
	return base == s
}
func (s slotImage) encode() ([]byte, error) {
	b, err := binary.Append(nil, le, s)
	if err != nil || s.Claimed == 0 {
		return b, err
	}
	var event migration.Event
	if _, err = binary.Decode(s.Current[16:], le, &event); err != nil {
		return nil, err
	}
	item := migration.Claim{Operation: s.Read, Port: s.Port, Session: s.Session, SessionGen: s.SessionGen, Claim: le.Uint64(s.Current[:]), Stage: 3, Event: event}
	r := migration.Record{Kind: migration.ClaimKind, Owner: s.Port, Generation: s.OwnerGen, Parts: 1, Cut: s.Plan.Operation.Serial, Entries: []any{item}}
	claim, err := r.MarshalBinary()
	if err != nil {
		return nil, err
	}
	return append(b, claim...), nil
}
func (h *Handoff) capture() ([]byte, error) {
	e := h.e
	e.producer.Lock()
	defer e.producer.Unlock()
	e.mu.Lock()
	defer e.mu.Unlock()
	o := &e.owner
	if !o.revoked || o.phase != 3 || !o.closed || o.uncertain || o.lease != nil || len(o.completion) != 48 || o.offset != 4096 || o.count != 65536 || !o.opened {
		return nil, control.ErrAgain
	}
	s := h.baseImage()
	copy(s.Event[:], o.completion)
	save := func(op control.Op, handle uint64, b *[64]byte) bool {
		r, ok := o.take[op.Serial]
		if !ok || !bytes.Equal(r.input, takeInput(handle, op)) || r.reply.Status != 0 || r.reply.Business != 0 || r.reply.Value != 0 || len(r.reply.Payload) != 64 {
			return false
		}
		copy(b[:], r.reply.Payload)
		return true
	}
	if !save(s.FirstTake, 43, &s.Drained) {
		return nil, control.ErrDenied
	}
	if o.claim != 0 {
		s.Claimed = 1
		s.SecondTake = control.Op(e.operation(5))
		if o.claim != 2 || len(o.take) != 2 || !save(s.SecondTake, 44, &s.Current) {
			return nil, control.ErrDenied
		}
	} else {
		if len(o.take) != 1 {
			return nil, control.ErrDenied
		}
		s.Queued = 1
	}
	if !s.validate(h.baseImage()) {
		return nil, control.ErrDenied
	}
	b, err := s.encode()
	if err == nil {
		e.portMoved = true
		e.cfg.Log("GLENDA:PORT frozen P=1 R=0 Q=%d L=%d claim=%d", s.Queued, s.Claimed, o.claim)
	}
	return b, err
}
func (h *Handoff) decode(b []byte) (slotImage, bool) {
	var s slotImage
	if _, e := binary.Decode(b, le, &s); e != nil || !s.validate(h.baseImage()) {
		return slotImage{}, false
	}
	check, err := s.encode()
	if err != nil || !bytes.Equal(check, b) {
		return slotImage{}, false
	}
	// The provider on B retains its own outcome. A state transfer must
	// match that record independently of the digest supplied by A.
	h.e.mu.Lock()
	defer h.e.mu.Unlock()
	v := h.e.server
	return s, v.accepted && v.closed && v.final == s.Event
}
func (h *Handoff) publish(s slotImage) error {
	e := h.e
	e.producer.Lock()
	defer e.producer.Unlock()
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.portMoved || e.cfg.Local != 2 {
		return control.ErrDenied
	}
	o := owner{opened: true, closed: true, revoked: true, phase: 3, count: s.Size, offset: s.Offset,
		completion: slices.Clone(s.Event[:]), take: make(map[uint64]recorded)}
	o.take[s.FirstTake.Serial] = recorded{takeInput(43, s.FirstTake), Reply{Payload: slices.Clone(s.Drained[:])}}
	if s.Claimed == 1 {
		o.claim = le.Uint64(s.Current[:])
		o.take[s.SecondTake.Serial] = recorded{takeInput(44, s.SecondTake), Reply{Payload: slices.Clone(s.Current[:])}}
	}
	e.owner = o
	e.portMoved = true
	e.cfg.Log("GLENDA:PORT active generation=2 P=1 R=0 Q=%d L=%d claim=%d", s.Queued, s.Claimed, o.claim)
	return nil
}
