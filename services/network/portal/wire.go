// Package portal implements the authenticated node association and framing
// layer of Portal v1. Local services retain ownership of business outcomes.
package portal

import (
	"encoding/binary"
	"errors"
	"io"
)

const (
	HeaderSize          = 56
	MaxFrame            = 65536
	ControlLane  uint8  = 1
	BusinessLane uint8  = 2
	Recovery     uint8  = 1
	Normal       uint8  = 2
	Unlimited    uint64 = ^uint64(0)
	ALPN                = "glenda-portal/1"
)
const (
	Hello uint16 = iota + 1
	Ready
	Bind
	Unbind
	Invoke
	Check
	Cancel
	Claim
	Bulk
	MemberMessage
	Control
)
const (
	Moved int32 = -101 - iota
	Paused
	InProgress
	Conflict
	NoBinding
)

var (
	le           = binary.LittleEndian
	ErrProtocol  = errors.New("portal: invalid protocol")
	ErrCredit    = errors.New("portal: no admission credit")
	ErrDenied    = errors.New("portal: not authorized")
	ErrClosed    = errors.New("portal: closed before admission")
	ErrUnknown   = errors.New("portal: admitted, outcome unknown")
	ErrDuplicate = errors.New("portal: live association already exists")
)

type Peer struct{ Node, Boot uint64 }
type ID struct{ Issuer, Serial uint64 }
type Ref struct {
	ID  ID
	Sub uint64
}
type Op struct{ Epoch, Serial uint64 }
type Token struct{ Slot, Generation uint64 }

func (i ID) Valid() bool    { return i.Issuer != 0 && i.Serial != 0 }
func (t Token) Valid() bool { return t.Slot != 0 && t.Generation != 0 }

type Frame struct {
	Kind      uint16
	Internal  bool
	XID, SID  uint64
	Op        Op
	Remaining uint64
	Method    uint32
	Status    int32
	Body      []byte
	Reply     bool
}

func (f Frame) valid() bool {
	if f.Kind < Hello || f.Kind > Control || f.XID == 0 || len(f.Body) > MaxFrame-HeaderSize {
		return false
	}
	if f.Reply {
		if f.Remaining != 0 || f.Status != 0 && (len(f.Body) != 0 || !((f.Status >= -22 && f.Status < 0 && f.Status != -16) || (f.Status <= Moved && f.Status >= NoBinding))) {
			return false
		}
	} else if f.Status != 0 {
		return false
	}
	if f.Kind == Hello || f.Kind == Ready || f.Kind == MemberMessage {
		if f.Internal || f.Op != (Op{}) {
			return false
		}
	} else if f.Op.Epoch == 0 || f.Op.Serial == 0 {
		return false
	}
	if f.Kind != Bulk && (f.SID != 0) != (f.Kind >= Unbind && f.Kind <= Claim) {
		return false
	}
	if (f.Kind == Control || f.Kind == Bulk && f.SID == 0) && !f.Internal {
		return false
	}
	return (f.Method == 0) == (f.Kind <= Unbind)
}
func (f Frame) on(lane uint8) bool {
	switch f.Kind {
	case Hello, Ready, Invoke, Bulk:
		return lane == ControlLane || lane == BusinessLane
	default:
		return lane == ControlLane
	}
}
func (f Frame) matches(r Frame) bool {
	return r.Reply && r.XID == f.XID && r.Kind == f.Kind && r.SID == f.SID && r.Op == f.Op && r.Method == f.Method && r.Internal == f.Internal
}
func (f Frame) MarshalBinary() ([]byte, error) {
	if !f.valid() {
		return nil, ErrProtocol
	}
	b := make([]byte, HeaderSize+len(f.Body))
	le.PutUint32(b, uint32(len(b)))
	le.PutUint16(b[4:], f.Kind)
	if f.Reply {
		b[6] = 1
	}
	if f.Internal {
		b[6] |= 2
	}
	le.PutUint64(b[8:], f.XID)
	le.PutUint64(b[16:], f.SID)
	le.PutUint64(b[24:], f.Op.Epoch)
	le.PutUint64(b[32:], f.Op.Serial)
	le.PutUint64(b[40:], f.Remaining)
	le.PutUint32(b[48:], f.Method)
	le.PutUint32(b[52:], uint32(f.Status))
	copy(b[56:], f.Body)
	return b, nil
}

// ParseFrame borrows an exact datagram. The body remains valid while b is owned.
func ParseFrame(b []byte) (Frame, error) {
	if len(b) < HeaderSize || len(b) > MaxFrame || int(le.Uint32(b)) != len(b) || le.Uint16(b[6:]) > 3 {
		return Frame{}, ErrProtocol
	}
	f := Frame{Kind: le.Uint16(b[4:]), Reply: b[6]&1 != 0, Internal: b[6]&2 != 0, XID: le.Uint64(b[8:]), SID: le.Uint64(b[16:]), Op: Op{le.Uint64(b[24:]), le.Uint64(b[32:])}, Remaining: le.Uint64(b[40:]), Method: le.Uint32(b[48:]), Status: int32(le.Uint32(b[52:])), Body: b[56:]}
	if !f.valid() {
		return Frame{}, ErrProtocol
	}
	return f, nil
}
func ReadFrame(r io.Reader) (Frame, error) {
	var h [HeaderSize]byte
	if _, err := io.ReadFull(r, h[:]); err != nil {
		return Frame{}, err
	}
	n := le.Uint32(h[:])
	if n < HeaderSize || n > MaxFrame {
		return Frame{}, ErrProtocol
	}
	b := make([]byte, n)
	copy(b, h[:])
	if _, err := io.ReadFull(r, b[HeaderSize:]); err != nil {
		return Frame{}, err
	}
	return ParseFrame(b)
}
func WriteFrame(w io.Writer, f Frame) error {
	b, err := f.MarshalBinary()
	if err != nil {
		return err
	}
	n, err := w.Write(b)
	if err == nil && n != len(b) {
		return io.ErrShortWrite
	}
	return err
}

// Window is valid only inside the authenticated RC association that created it.
type Window struct {
	Address, Bytes uint64
	RKey           uint32
}

func (w Window) Valid() bool { return w.Bytes > 0 && w.Bytes <= Unlimited-w.Address }
func (w Window) MarshalBinary() ([]byte, error) {
	if !w.Valid() {
		return nil, ErrProtocol
	}
	b := make([]byte, 24)
	le.PutUint64(b, w.Address)
	le.PutUint64(b[8:], w.Bytes)
	le.PutUint32(b[16:], w.RKey)
	return b, nil
}
func ParseWindow(b []byte) (Window, error) {
	if len(b) != 24 || le.Uint32(b[20:]) != 0 {
		return Window{}, ErrProtocol
	}
	w := Window{le.Uint64(b), le.Uint64(b[8:]), le.Uint32(b[16:])}
	if !w.Valid() {
		return Window{}, ErrProtocol
	}
	return w, nil
}
