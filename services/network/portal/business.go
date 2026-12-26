package portal

import (
	"regexp"
	"slices"
)

var protocolName = regexp.MustCompile(`^([a-z][a-z0-9_]*\.)+[A-Z][A-Za-z0-9]*@[0-9]+\.[0-9]+\.[0-9]+$`)

// Binding carries only names of pre-authorized objects. Acceptance still
// requires the resource owner to check the registered branch and IDL digest.
type Binding struct {
	Actor, Partition, Branch ID
	BranchGen                uint64
	Object                   Ref
	OwnerGen                 uint64
	Protocol                 string
	Methods                  []uint32
}

func putID(b []byte, id ID) { le.PutUint64(b, id.Issuer); le.PutUint64(b[8:], id.Serial) }
func getID(b []byte) ID     { return ID{le.Uint64(b), le.Uint64(b[8:])} }
func (b Binding) Valid() bool {
	if !b.Actor.Valid() || !b.Partition.Valid() || !b.Branch.Valid() || b.BranchGen == 0 || !b.Object.ID.Valid() || b.OwnerGen == 0 || len(b.Methods) == 0 || len(b.Methods) > 1024 || len(b.Protocol) > MaxFrame-HeaderSize-92-4*len(b.Methods) || !protocolName.MatchString(b.Protocol) {
		return false
	}
	var prev uint32
	for _, m := range b.Methods {
		if m <= prev {
			return false
		}
		prev = m
	}
	return true
}
func (b Binding) MarshalBinary() ([]byte, error) {
	if !b.Valid() {
		return nil, ErrProtocol
	}
	n := len(b.Protocol)
	v := make([]byte, 92+n+4*len(b.Methods))
	putID(v, b.Actor)
	putID(v[16:], b.Partition)
	putID(v[32:], b.Branch)
	le.PutUint64(v[48:], b.BranchGen)
	putID(v[56:], b.Object.ID)
	le.PutUint64(v[72:], b.Object.Sub)
	le.PutUint64(v[80:], b.OwnerGen)
	le.PutUint16(v[88:], uint16(n))
	copy(v[90:], b.Protocol)
	le.PutUint16(v[90+n:], uint16(len(b.Methods)))
	for i, m := range b.Methods {
		le.PutUint32(v[92+n+i*4:], m)
	}
	return v, nil
}
func ParseBinding(v []byte) (Binding, error) {
	if len(v) < 92 || len(v) > MaxFrame-HeaderSize {
		return Binding{}, ErrProtocol
	}
	n := int(le.Uint16(v[88:]))
	if 92+n > len(v) {
		return Binding{}, ErrProtocol
	}
	count := int(le.Uint16(v[90+n:]))
	if count > 1024 || 92+n+4*count != len(v) {
		return Binding{}, ErrProtocol
	}
	b := Binding{getID(v), getID(v[16:]), getID(v[32:]), le.Uint64(v[48:]), Ref{getID(v[56:]), le.Uint64(v[72:])}, le.Uint64(v[80:]), string(v[90 : 90+n]), make([]uint32, count)}
	for i := range b.Methods {
		b.Methods[i] = le.Uint32(v[92+n+4*i:])
	}
	if !b.Valid() {
		return Binding{}, ErrProtocol
	}
	return b, nil
}

type Grant struct {
	Object    Ref
	OwnerGen  uint64
	Branch    ID
	BranchGen uint64
}

func (g Grant) Valid() bool {
	return g.Object.ID.Valid() && g.OwnerGen != 0 && g.Branch.Valid() && g.BranchGen != 0
}
func (g Grant) MarshalBinary() ([]byte, error) {
	if !g.Valid() {
		return nil, ErrProtocol
	}
	v := make([]byte, 56)
	putID(v, g.Object.ID)
	le.PutUint64(v[16:], g.Object.Sub)
	le.PutUint64(v[24:], g.OwnerGen)
	putID(v[32:], g.Branch)
	le.PutUint64(v[48:], g.BranchGen)
	return v, nil
}
func ParseGrant(v []byte) (Grant, error) {
	if len(v) != 56 {
		return Grant{}, ErrProtocol
	}
	g := Grant{Ref{getID(v), le.Uint64(v[16:])}, le.Uint64(v[24:]), getID(v[32:]), le.Uint64(v[48:])}
	if !g.Valid() {
		return Grant{}, ErrProtocol
	}
	return g, nil
}

type Part struct {
	Kind, Index uint16
	Bytes       uint32
	Token       Token
}
type Selector struct {
	Offset, Kind uint16
	Binding      uint64
}
type Call struct {
	Values    []byte
	Parts     []Part
	Selectors []Selector
}
type Result struct {
	Business int64
	Value    uint64
	Payload  []byte
	Parts    []Part
}

func putPart(v []byte, p Part) {
	le.PutUint16(v, p.Kind)
	le.PutUint16(v[2:], p.Index)
	le.PutUint32(v[4:], p.Bytes)
	le.PutUint64(v[8:], p.Token.Slot)
	le.PutUint64(v[16:], p.Token.Generation)
}
func getPart(v []byte) Part {
	return Part{le.Uint16(v), le.Uint16(v[2:]), le.Uint32(v[4:]), Token{le.Uint64(v[8:]), le.Uint64(v[16:])}}
}
func (c Call) Valid() bool {
	if len(c.Values) > 64 || len(c.Parts) > 64 || len(c.Selectors) > 8 {
		return false
	}
	for i, p := range c.Parts {
		if int(p.Index) != i || p.Bytes == 0 || !(p.Kind == 1 && p.Token.Valid() || p.Kind == 2 && p.Token == (Token{})) {
			return false
		}
	}
	next := 0
	for _, s := range c.Selectors {
		off := int(s.Offset)
		if off < next || off+8 > len(c.Values) || s.Kind < 1 || s.Kind > 4 || s.Binding == 0 || le.Uint64(c.Values[off:]) != 0 {
			return false
		}
		next = off + 8
	}
	return true
}

// Signature matches the approved IDL fields before the receiver resolves any
// sid. Binding numbers themselves must be checked against local authority.
type Field struct{ Offset, Kind uint16 }

func (c Call) Signature(f Frame, values int, numbered bool, fields []Field) bool {
	if !c.Valid() || len(c.Values) != values || f.Internal == numbered || len(fields) != len(c.Selectors) {
		return false
	}
	if numbered && (values < 16 || le.Uint64(c.Values) != f.Op.Epoch || le.Uint64(c.Values[8:]) != f.Op.Serial) {
		return false
	}
	for i, s := range c.Selectors {
		if fields[i] != (Field{s.Offset, s.Kind}) {
			return false
		}
	}
	return true
}
func (c Call) MarshalBinary() ([]byte, error) {
	if !c.Valid() {
		return nil, ErrProtocol
	}
	n := len(c.Values)
	b := make([]byte, 8+n+24*len(c.Parts)+16*len(c.Selectors))
	le.PutUint16(b, uint16(n))
	le.PutUint16(b[2:], uint16(len(c.Parts)))
	le.PutUint16(b[4:], uint16(len(c.Selectors)))
	copy(b[8:], c.Values)
	v := b[8+n:]
	for _, p := range c.Parts {
		putPart(v, p)
		v = v[24:]
	}
	for _, s := range c.Selectors {
		le.PutUint16(v, s.Offset)
		le.PutUint16(v[2:], s.Kind)
		le.PutUint64(v[8:], s.Binding)
		v = v[16:]
	}
	return b, nil
}
func ParseCall(b []byte) (Call, error) {
	if len(b) < 8 || le.Uint16(b[6:]) != 0 {
		return Call{}, ErrProtocol
	}
	n, p, r := int(le.Uint16(b)), int(le.Uint16(b[2:])), int(le.Uint16(b[4:]))
	if n > 64 || p > 64 || r > 8 || len(b) != 8+n+p*24+r*16 {
		return Call{}, ErrProtocol
	}
	c := Call{slices.Clone(b[8 : 8+n]), make([]Part, p), make([]Selector, r)}
	v := b[8+n:]
	for i := range c.Parts {
		c.Parts[i] = getPart(v)
		v = v[24:]
	}
	for i := range c.Selectors {
		if le.Uint32(v[4:]) != 0 {
			return Call{}, ErrProtocol
		}
		c.Selectors[i] = Selector{le.Uint16(v), le.Uint16(v[2:]), le.Uint64(v[8:])}
		v = v[16:]
	}
	if !c.Valid() {
		return Call{}, ErrProtocol
	}
	return c, nil
}
func (r Result) Valid() bool {
	if r.Business != 0 {
		return r.Value == 0 && len(r.Payload) == 0 && len(r.Parts) == 0
	}
	if len(r.Payload) > 64 || len(r.Payload) > 0 && r.Value != 0 || len(r.Parts) > 64 {
		return false
	}
	prev := -1
	for _, p := range r.Parts {
		if p.Kind != 2 || p.Index >= 64 || int(p.Index) <= prev || !(p.Bytes == 0 && p.Token == (Token{}) || p.Bytes != 0 && p.Token.Valid()) {
			return false
		}
		prev = int(p.Index)
	}
	return true
}

// Fits checks every returned output against the corresponding declared limit.
// The method adapter must also check its semantic prefix (e.g. count*48).
func (r Result) Fits(c Call) bool {
	if !r.Valid() || !c.Valid() {
		return false
	}
	if r.Business != 0 {
		return true
	}
	i := 0
	for _, p := range c.Parts {
		if p.Kind == 2 {
			if i == len(r.Parts) || r.Parts[i].Index != p.Index || r.Parts[i].Bytes > p.Bytes {
				return false
			}
			i++
		}
	}
	return len(r.Parts) == i
}
func (r Result) MarshalBinary() ([]byte, error) {
	if !r.Valid() {
		return nil, ErrProtocol
	}
	b := make([]byte, 24+len(r.Payload)+24*len(r.Parts))
	le.PutUint64(b, uint64(r.Business))
	le.PutUint64(b[8:], r.Value)
	le.PutUint16(b[16:], uint16(len(r.Payload)))
	le.PutUint16(b[18:], uint16(len(r.Parts)))
	copy(b[24:], r.Payload)
	for i, p := range r.Parts {
		putPart(b[24+len(r.Payload)+24*i:], p)
	}
	return b, nil
}
func ParseResult(b []byte) (Result, error) {
	if len(b) < 24 || le.Uint32(b[20:]) != 0 {
		return Result{}, ErrProtocol
	}
	n, p := int(le.Uint16(b[16:])), int(le.Uint16(b[18:]))
	if n > 64 || p > 64 || len(b) != 24+n+24*p {
		return Result{}, ErrProtocol
	}
	r := Result{int64(le.Uint64(b)), le.Uint64(b[8:]), slices.Clone(b[24 : 24+n]), make([]Part, p)}
	for i := range r.Parts {
		r.Parts[i] = getPart(b[24+n+24*i:])
	}
	if !r.Valid() {
		return Result{}, ErrProtocol
	}
	return r, nil
}
