// Package migration implements the frozen native migration command and
// snapshot formats. Parsing is not authorization or permission to resume.
package migration

import (
	"crypto/sha256"
	"encoding/binary"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

var le = binary.LittleEndian
var ErrInvalid = control.ErrInvalid

type ID = control.ID
type Ref = control.Ref
type Op = control.Op
type Peer = control.Peer
type Token = control.Token
type Digest = control.Digest
type State = control.State

const (
	ThreadFamily uint32 = 7
	MapFamily    uint32 = 8
	WaitFamily   uint32 = 9
)

type Block struct {
	Token  Token
	Bytes  uint64
	Digest Digest
}

func (b Block) Valid() bool {
	return b.Token.Slot != 0 && b.Token.Generation != 0 && b.Bytes != 0 && b.Bytes <= portal.MaxRecord
}
func (b Block) Matches(data []byte) bool {
	return b.Valid() && b.Bytes == uint64(len(data)) && b.Digest == sha256.Sum256(data)
}

type Choice struct{ Decision, Reserved uint32 }

func (c Choice) valid() bool {
	return c.Reserved == 0 && (c.Decision == control.Commit || c.Decision == control.Abort)
}
func (c Choice) next(old, next uint64) bool {
	return c.valid() && (c.Decision == control.Commit && old != ^uint64(0) && next == old+1 || c.Decision == control.Abort && next == old)
}

type Key struct {
	Scope, Reserved uint32
	Base            Ref
	Position        uint64
}

func (k Key) Valid() bool {
	return k.Reserved == 0 && (k.Scope == 1 || k.Scope == 2) && k.Base.ID.Valid() && k.Position%4 == 0 && k.Position <= ^uint64(0)-4
}

type PrepareThread struct {
	OwnerGen         uint64
	From, To         Peer
	Space            ID
	ImageGen, MapSeq uint64
	Plan             ID
}
type StageThread struct {
	MapSeq  uint64
	Context Block
}
type ReportThread struct {
	Role, Reserved uint32
	MapSeq         uint64
	Digest         Digest
}
type DecideThread struct {
	Choice Choice
	NewGen uint64
	Digest Digest
}
type PrepareMap struct {
	MapSeq, OwnerGen uint64
	Entry            Block
}
type ReportMap struct {
	MapSeq         uint64
	Step, Reserved uint32
	Record         ID
}
type SealMap struct{ MapSeq, Offset, Length uint64 }
type PublishMap struct {
	Choice         Choice
	MapSeq, NewGen uint64
	Entry          Block
}
type HoldWait struct {
	Thread    Ref
	Operation Op
	From, To  Peer
	RunGen    uint64
}
type RouteWait struct {
	Choice   Choice
	ThreadOp ID
	RunGen   uint64
}
type PreparePair struct {
	X, Y                       Key
	YGen                       uint64
	Wake, Move, Compare, Flags uint32
}
type DecidePair struct {
	Choice       Choice
	YGen         uint64
	Woken, Moved uint32
	List         Block
}
type Waiter struct {
	Wait       Ref
	Operation  Op
	Generation uint64
}
type Request struct {
	Method   uint32
	Op       Op
	Object   Ref
	Expected uint64
	Body     any
}

func (q Request) Family() uint32 {
	switch q.Method / 10 {
	case 5:
		return ThreadFamily
	case 6:
		return MapFamily
	case 7:
		return WaitFamily
	}
	return 0
}
func validRange(start, length uint64) bool { return length != 0 && length <= ^uint64(0)-start }
func (q Request) Valid() bool {
	if !q.Op.Valid() || !q.Object.ID.Valid() || q.Expected == 0 && q.Family() != MapFamily {
		return false
	}
	switch v := q.Body.(type) {
	case PrepareThread:
		return q.Method == 50 && q.Expected != ^uint64(0) && v.OwnerGen != 0 && v.From.Valid() && v.To.Valid() && v.From.Node != v.To.Node && v.Space.Valid() && v.ImageGen != 0 && v.MapSeq != 0 && v.Plan.Valid()
	case StageThread:
		return q.Method == 51 && v.MapSeq != 0 && v.Context.Valid() && v.Context.Bytes >= 536
	case ReportThread:
		return q.Method == 52 && (v.Role == 1 || v.Role == 2) && v.Reserved == 0 && v.MapSeq != 0
	case DecideThread:
		return q.Method == 53 && v.Choice.next(q.Expected, v.NewGen) && (v.Choice.Decision != control.Commit || v.Digest != (Digest{}))
	case PrepareMap:
		return q.Method == 60 && v.MapSeq != 0 && v.OwnerGen != 0 && v.Entry.Valid() && v.Entry.Bytes == 136
	case ReportMap:
		return q.Method == 61 && v.MapSeq != 0 && v.Step >= 1 && v.Step <= 4 && v.Reserved == 0 && v.Record.Valid()
	case SealMap:
		return q.Method == 62 && q.Expected != 0 && v.MapSeq != 0 && validRange(v.Offset, v.Length)
	case PublishMap:
		return q.Method == 63 && v.MapSeq != 0 && v.Choice.next(q.Expected, v.NewGen) && (v.Entry == (Block{}) || v.Entry.Valid() && v.Entry.Bytes == 136)
	case HoldWait:
		return q.Method == 70 && v.Thread.ID.Valid() && v.Operation.Valid() && v.From.Valid() && v.To.Valid() && v.From.Node != v.To.Node && v.RunGen != 0
	case RouteWait:
		return q.Method == 71 && v.Choice.valid() && v.ThreadOp.Valid() && v.RunGen != 0
	case PreparePair:
		return q.Method == 72 && v.X.Valid() && v.Y.Valid() && v.X != v.Y && v.YGen != 0 && v.Flags <= 1 && (v.Flags != 0 || v.Compare == 0)
	case DecidePair:
		n := uint64(v.Woken) + uint64(v.Moved)
		return q.Method == 73 && v.Choice.valid() && v.YGen != 0 && (n == 0 && v.List == (Block{}) || n > 0 && v.List.Valid() && v.List.Bytes == 48*n)
	}
	return false
}
func (q Request) MarshalBinary() ([]byte, error) {
	if !q.Valid() {
		return nil, ErrInvalid
	}
	b := make([]byte, 32+binary.Size(q.Body))
	if _, err := binary.Encode(b, le, q.Object); err != nil {
		return nil, err
	}
	le.PutUint64(b[24:], q.Expected)
	_, err := binary.Encode(b[32:], le, q.Body)
	return b, err
}
func decodeAs[T any](b []byte) (any, error) {
	var item T
	if len(b) != binary.Size(item) {
		return nil, ErrInvalid
	}
	if _, e := binary.Decode(b, le, &item); e != nil {
		return nil, ErrInvalid
	}
	return item, nil
}
func ParseRequest(method uint32, op Op, b []byte) (Request, error) {
	q := Request{Method: method, Op: op}
	if len(b) < 32 {
		return Request{}, ErrInvalid
	}
	if _, e := binary.Decode(b, le, &q.Object); e != nil {
		return Request{}, ErrInvalid
	}
	q.Expected = le.Uint64(b[24:])
	var decode func([]byte) (any, error)
	switch method {
	case 50:
		decode = decodeAs[PrepareThread]
	case 51:
		decode = decodeAs[StageThread]
	case 52:
		decode = decodeAs[ReportThread]
	case 53:
		decode = decodeAs[DecideThread]
	case 60:
		decode = decodeAs[PrepareMap]
	case 61:
		decode = decodeAs[ReportMap]
	case 62:
		decode = decodeAs[SealMap]
	case 63:
		decode = decodeAs[PublishMap]
	case 70:
		decode = decodeAs[HoldWait]
	case 71:
		decode = decodeAs[RouteWait]
	case 72:
		decode = decodeAs[PreparePair]
	case 73:
		decode = decodeAs[DecidePair]
	default:
		return Request{}, ErrInvalid
	}
	var err error
	q.Body, err = decode(b[32:])
	if err != nil || !q.Valid() {
		return Request{}, ErrInvalid
	}
	return q, nil
}
func ParseCommand(f portal.Frame) (Request, error) {
	if f.Kind != portal.Control || f.Reply || f.SID != 0 || !f.Internal || f.Status != 0 {
		return Request{}, ErrInvalid
	}
	return ParseRequest(f.Method, Op(f.Op), f.Body)
}
func (q Request) Command(remaining uint64) (portal.Frame, error) {
	b, e := q.MarshalBinary()
	if e != nil {
		return portal.Frame{}, e
	}
	return portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(q.Op), Method: q.Method, Remaining: remaining, Body: b}, nil
}

// ContentDigest omits only association-local tokens. Reconciliation still
// requires authenticating and matching the newly sealed bytes.
func (q Request) ContentDigest() (Digest, error) {
	b, e := q.MarshalBinary()
	if e != nil {
		return Digest{}, e
	}
	switch q.Method {
	case 51:
		clear(b[40:56])
	case 60:
		clear(b[48:64])
	case 63, 73:
		clear(b[56:72])
	}
	return sha256.Sum256(le.AppendUint32(b, q.Method)), nil
}
func (d DecidePair) ParseList(b []byte) ([]Waiter, error) {
	n := uint64(d.Woken) + uint64(d.Moved)
	if n == 0 && len(b) == 0 && d.List == (Block{}) {
		return nil, nil
	}
	if n == 0 || !d.List.Matches(b) || 48*n != uint64(len(b)) {
		return nil, ErrInvalid
	}
	list := make([]Waiter, n)
	if _, e := binary.Decode(b, le, list); e != nil {
		return nil, ErrInvalid
	}
	seen := make(map[Ref]bool)
	for _, w := range list {
		if !w.Wait.ID.Valid() || !w.Operation.Valid() || w.Generation == 0 || seen[w.Wait] {
			return nil, ErrInvalid
		}
		seen[w.Wait] = true
	}
	return list, nil
}
