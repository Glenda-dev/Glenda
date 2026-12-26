// Package control supplies the independent local service state machines for
// CLUSTER_CONTROL §3–7. It owns no transport, scheduler or global registry.
// Portal strips the encoding, authenticates the association and passes the
// internal Op and METHOD along with each command body.
package control

import (
	"cmp"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"slices"
	"unicode/utf8"
)

var (
	ErrInvalid = errors.New("control: invalid body")
	ErrDenied  = errors.New("control: unauthorized or conflicting action")
	ErrAgain   = errors.New("control: unresolved dependency")
	ErrDisk    = errors.New("control: durable record unavailable")
	le         = binary.LittleEndian
)

const (
	Branch uint32 = iota + 1
	Quota
	Reserve
	Ownership
	Storage
	Evacuation
)
const (
	Preparing uint32 = iota + 1
	Prepared
	Draining
	Decided
	Active
	Aborted
	Isolated
	Settled
	NoWriter
)
const (
	Clear uint32 = iota
	Participants
	Hardware
	Persistence
	Authority
	Majority
	Missing
	Insufficient
)
const (
	Commit uint32 = iota + 1
	Abort
)
const (
	CPU uint32 = iota + 1
	DMA
	RDMA
	Mapping
	Entry
	Pending
)

type ID struct{ Issuer, Serial uint64 }
type Peer struct{ Node, Boot uint64 }
type Ref struct {
	ID  ID
	Sub uint64
}
type Token struct{ Slot, Generation uint64 }
type Op struct{ Epoch, Serial uint64 }
type Digest = [32]byte

func (i ID) Valid() bool   { return i.Issuer != 0 && i.Serial != 0 }
func (p Peer) Valid() bool { return p.Node != 0 && p.Boot != 0 }
func (o Op) Valid() bool   { return o.Epoch != 0 && o.Serial != 0 }

type Binding struct {
	Actor, Partition, Branch ID
	BranchGen                uint64
	Object                   Ref
	OwnerGen                 uint64
	Protocol                 string
	Methods                  []uint32
}
type Evidence struct {
	Branch                   ID
	Holder                   Peer
	Range                    Ref
	Offset, Bytes, AccessGen uint64
	Path, Kind               uint32
	Issuer, Record           ID
}
type Transfer struct {
	From, To Peer
	NewGen   uint64
	Schema   string
	External []Ref
}
type Blocker struct {
	Object         Ref
	Owner          Peer
	Family, Reason uint32
	Generation     uint64
}
type State struct {
	Phase, Reason uint32
	Generation    uint64
	Peer          Peer
	Progress      uint64
}
type Request struct {
	Method                        uint32
	Op                            Op
	Object                        Ref
	Expected                      uint64
	Owner                         Peer
	OwnerGen                      uint64
	Parent                        ID
	ParentGen                     uint64
	Receiver, Point               Peer
	Bind                          Binding
	Branch                        ID
	BranchGen                     uint64
	Evidence                      Evidence
	Family, Unit                  uint32
	Amount                        uint64
	From, To                      Peer
	Plan                          ID
	Target                        Peer
	Reservations                  []ID
	Transfer                      Transfer
	Index                         uint32
	Data                          Token
	Bytes                         uint64
	Count                         uint32
	Total                         uint64
	Digest                        Digest
	Decision                      uint32
	NewGen                        uint64
	Mount                         Ref
	MountGen                      uint64
	Next                          Peer
	Source                        Peer
	Gate, Version, Pending, Start uint64
	Limit                         uint32
}
type Page struct {
	Version, Next uint64
	Blockers      []Blocker
}

type encoder []byte

func (e *encoder) u16(x uint16)  { *e = le.AppendUint16(*e, x) }
func (e *encoder) u32(x uint32)  { *e = le.AppendUint32(*e, x) }
func (e *encoder) u64(x uint64)  { *e = le.AppendUint64(*e, x) }
func (e *encoder) id(i ID)       { e.u64(i.Issuer); e.u64(i.Serial) }
func (e *encoder) peer(p Peer)   { e.u64(p.Node); e.u64(p.Boot) }
func (e *encoder) ref(r Ref)     { e.id(r.ID); e.u64(r.Sub) }
func (e *encoder) str(s string)  { e.u16(uint16(len(s))); *e = append(*e, s...) }
func (e *encoder) hash(d Digest) { *e = append(*e, d[:]...) }
func (e *encoder) block(b Blocker) {
	e.ref(b.Object)
	e.peer(b.Owner)
	e.u32(b.Family)
	e.u32(b.Reason)
	e.u64(b.Generation)
}
func (e *encoder) transfer(t Transfer) {
	e.peer(t.From)
	e.peer(t.To)
	e.u64(t.NewGen)
	e.str(t.Schema)
	e.u32(uint32(len(t.External)))
	for _, r := range t.External {
		e.ref(r)
	}
}
func (e *encoder) binding(b Binding) {
	e.id(b.Actor)
	e.id(b.Partition)
	e.id(b.Branch)
	e.u64(b.BranchGen)
	e.ref(b.Object)
	e.u64(b.OwnerGen)
	e.str(b.Protocol)
	e.u16(uint16(len(b.Methods)))
	for _, m := range b.Methods {
		e.u32(m)
	}
}
func (e *encoder) evidence(v Evidence) {
	e.id(v.Branch)
	e.peer(v.Holder)
	e.ref(v.Range)
	e.u64(v.Offset)
	e.u64(v.Bytes)
	e.u64(v.AccessGen)
	e.u32(v.Path)
	e.u32(v.Kind)
	e.id(v.Issuer)
	e.id(v.Record)
}

func (q Request) MarshalBinary() ([]byte, error) {
	if len(q.Transfer.External) > 1024 || len(q.Transfer.Schema) > 65535 || len(q.Bind.Protocol) > 65535 || len(q.Bind.Methods) > 1024 || len(q.Reservations) > 1024 {
		return nil, ErrInvalid
	}
	var e encoder
	e.ref(q.Object)
	e.u64(q.Expected)
	switch q.Method {
	case 1:
	case 2:
		e.peer(q.Owner)
		e.u64(q.OwnerGen)
	case 3:
		e.id(q.Parent)
		e.u64(q.ParentGen)
		e.peer(q.Receiver)
		e.peer(q.Point)
		e.binding(q.Bind)
	case 4, 5:
		e.id(q.Branch)
		e.u64(q.BranchGen)
		if q.Method == 4 {
			e.peer(q.Point)
		}
	case 6:
		e.evidence(q.Evidence)
	case 7, 8:
		e.u32(q.Family)
	case 10:
		e.u32(q.Unit)
		e.u64(q.Amount)
		e.peer(q.From)
		e.peer(q.To)
	case 11:
		e.id(q.Plan)
		e.u32(q.Unit)
		e.u64(q.Amount)
		e.peer(q.Target)
	case 12:
		e.id(q.Plan)
		e.u32(uint32(len(q.Reservations)))
		for _, i := range q.Reservations {
			e.id(i)
		}
	case 13:
		e.id(q.Plan)
	case 20:
		e.transfer(q.Transfer)
	case 21:
		e.u32(q.Index)
		e.u64(q.Data.Slot)
		e.u64(q.Data.Generation)
		e.u64(q.Bytes)
	case 22:
		e.u32(q.Count)
		e.u64(q.Total)
		e.hash(q.Digest)
	case 23:
		e.u32(q.Decision)
		e.transfer(q.Transfer)
		e.hash(q.Digest)
	case 24:
		e.u64(q.NewGen)
		e.hash(q.Digest)
	case 30, 31:
		e.ref(q.Mount)
		e.u64(q.MountGen)
		if q.Method == 30 {
			e.peer(q.Next)
		}
	case 40, 41:
		e.peer(q.Source)
		e.u64(q.Gate)
		if q.Method == 41 {
			e.u64(q.Version)
			e.u64(q.Pending)
			e.hash(q.Digest)
		}
	case 42:
		e.u64(q.Start)
		e.u32(q.Limit)
	default:
		return nil, ErrInvalid
	}
	_, err := ParseRequest(q.Method, q.Op, e)
	if err != nil {
		return nil, err
	}
	return e, nil
}

type decoder struct {
	b   []byte
	bad bool
}

func (d *decoder) take(n int) []byte {
	if n > len(d.b) {
		d.bad = true
		return make([]byte, n)
	}
	b := d.b[:n]
	d.b = d.b[n:]
	return b
}
func (d *decoder) u16() uint16 { return le.Uint16(d.take(2)) }
func (d *decoder) u32() uint32 { return le.Uint32(d.take(4)) }
func (d *decoder) u64() uint64 { return le.Uint64(d.take(8)) }
func (d *decoder) id() ID      { return ID{d.u64(), d.u64()} }
func (d *decoder) peer() Peer  { return Peer{d.u64(), d.u64()} }
func (d *decoder) ref() Ref    { return Ref{d.id(), d.u64()} }
func (d *decoder) str() string {
	n := int(d.u16())
	if n == 0 || n > len(d.b) {
		d.bad = true
		return ""
	}
	b := d.take(n)
	if !utf8.Valid(b) {
		d.bad = true
	}
	return string(b)
}
func (d *decoder) count() uint32 {
	n := d.u32()
	if n > 1024 {
		d.bad = true
		return 0
	}
	return n
}
func (d *decoder) hash() Digest { return Digest(d.take(32)) }
func (d *decoder) done() bool   { return !d.bad && len(d.b) == 0 }
func (d *decoder) transfer() Transfer {
	t := Transfer{From: d.peer(), To: d.peer(), NewGen: d.u64(), Schema: d.str()}
	seen := map[Ref]bool{}
	for range d.count() {
		r := d.ref()
		if !r.ID.Valid() || seen[r] {
			d.bad = true
		}
		seen[r] = true
		t.External = append(t.External, r)
	}
	return t
}
func (d *decoder) binding() Binding {
	b := Binding{Actor: d.id(), Partition: d.id(), Branch: d.id(), BranchGen: d.u64(), Object: d.ref(), OwnerGen: d.u64(), Protocol: d.str()}
	n := d.u16()
	if n == 0 || n > 1024 {
		d.bad = true
		return b
	}
	var prev uint32
	for range n {
		m := d.u32()
		if m <= prev {
			d.bad = true
		}
		prev = m
		b.Methods = append(b.Methods, m)
	}
	if !b.Actor.Valid() || !b.Partition.Valid() || !b.Branch.Valid() || b.BranchGen == 0 || !b.Object.ID.Valid() || b.OwnerGen == 0 {
		d.bad = true
	}
	return b
}

func ParseRequest(method uint32, op Op, b []byte) (Request, error) {
	d := decoder{b: b}
	q := Request{Method: method, Op: op, Object: d.ref(), Expected: d.u64()}
	if !op.Valid() || !q.Object.ID.Valid() || q.Expected == 0 && method != 1 && method != 7 && method != 42 {
		return Request{}, ErrInvalid
	}
	switch method {
	case 1:
	case 2:
		q.Owner = d.peer()
		q.OwnerGen = d.u64()
		d.bad = d.bad || !q.Owner.Valid() || q.OwnerGen == 0
	case 3:
		q.Parent = d.id()
		q.ParentGen = d.u64()
		q.Receiver = d.peer()
		q.Point = d.peer()
		q.Bind = d.binding()
		d.bad = d.bad || !q.Receiver.Valid() || !q.Point.Valid() || q.ParentGen == 0 && q.Parent != (ID{}) || q.ParentGen != 0 && !q.Parent.Valid() || q.Bind.Object != q.Object || q.Bind.OwnerGen != q.Expected
	case 4, 5:
		q.Branch = d.id()
		q.BranchGen = d.u64()
		if method == 4 {
			q.Point = d.peer()
			d.bad = d.bad || !q.Point.Valid()
		}
		d.bad = d.bad || !q.Branch.Valid() || q.BranchGen == 0
	case 6:
		q.Evidence = Evidence{d.id(), d.peer(), d.ref(), d.u64(), d.u64(), d.u64(), d.u32(), d.u32(), d.id(), d.id()}
		v := q.Evidence
		d.bad = d.bad || v.Branch != (ID{}) && !v.Branch.Valid() || !v.Holder.Valid() || !v.Range.ID.Valid() || v.AccessGen == 0 || v.Path < 1 || v.Path > 6 || v.Kind < 1 || v.Kind > 2 || !v.Issuer.Valid() || !v.Record.Valid() || v.Bytes == 0 && v.Offset != 0 || v.Offset+v.Bytes < v.Offset
	case 7, 8:
		q.Family = d.u32()
		d.bad = d.bad || q.Family < 1 || q.Family > 9
	case 10:
		q.Unit = d.u32()
		q.Amount = d.u64()
		q.From = d.peer()
		q.To = d.peer()
		d.bad = d.bad || !q.From.Valid() || !q.To.Valid() || q.From == q.To
	case 11:
		q.Plan = d.id()
		q.Unit = d.u32()
		q.Amount = d.u64()
		q.Target = d.peer()
		d.bad = d.bad || !q.Target.Valid()
	case 12:
		q.Plan = d.id()
		seen := map[ID]bool{}
		for range d.count() {
			i := d.id()
			if seen[i] || !i.Valid() {
				d.bad = true
			}
			seen[i] = true
			q.Reservations = append(q.Reservations, i)
		}
		d.bad = d.bad || len(q.Reservations) == 0
	case 13:
		q.Plan = d.id()
	case 20:
		q.Transfer = d.transfer()
	case 21:
		q.Index = d.u32()
		q.Data = Token{d.u64(), d.u64()}
		q.Bytes = d.u64()
		d.bad = d.bad || q.Data.Slot == 0 || q.Data.Generation == 0 || q.Bytes == 0
	case 22:
		q.Count = d.u32()
		q.Total = d.u64()
		q.Digest = d.hash()
	case 23:
		q.Decision = d.u32()
		q.Transfer = d.transfer()
		q.Digest = d.hash()
		d.bad = d.bad || q.Decision != Commit && q.Decision != Abort
	case 24:
		q.NewGen = d.u64()
		q.Digest = d.hash()
		d.bad = d.bad || q.NewGen == 0 || q.NewGen != q.Expected+1
	case 30, 31:
		q.Mount = d.ref()
		q.MountGen = d.u64()
		if method == 30 {
			q.Next = d.peer()
			d.bad = d.bad || !q.Next.Valid()
		}
		d.bad = d.bad || !q.Mount.ID.Valid() || q.MountGen == 0
	case 40, 41:
		q.Source = d.peer()
		q.Gate = d.u64()
		if method == 41 {
			q.Version = d.u64()
			q.Pending = d.u64()
			q.Digest = d.hash()
			d.bad = d.bad || q.Version == 0
		}
		d.bad = d.bad || !q.Source.Valid() || q.Source.Boot != q.Expected || q.Gate == 0
	case 42:
		q.Start = d.u64()
		q.Limit = d.u32()
		d.bad = d.bad || q.Limit == 0 || q.Limit > 1024
	default:
		return Request{}, ErrInvalid
	}
	if method == 20 || method == 23 {
		v := q.Transfer
		d.bad = d.bad || !v.From.Valid() || !v.To.Valid() || v.From == v.To || v.NewGen != q.Expected+1 || v.NewGen == 0
	}
	if method == 10 || method == 11 {
		d.bad = d.bad || q.Unit < 1 || q.Unit > 4 || q.Amount == 0
	}
	if method >= 11 && method <= 13 {
		d.bad = d.bad || !q.Plan.Valid()
	}
	if !d.done() {
		return Request{}, ErrInvalid
	}
	return q, nil
}

func (s State) Bytes() []byte {
	var e encoder
	e.u32(s.Phase)
	e.u32(s.Reason)
	e.u64(s.Generation)
	e.peer(s.Peer)
	e.u64(s.Progress)
	return e
}
func ParseState(b []byte) (State, error) { return ParseStateFor(0, b) }

// ParseStateFor accepts the unallocated map generation only while an initial
// mapping is still unpublished or its creation was abandoned. Other families
// retain the control protocol's nonzero-generation rule.
func ParseStateFor(family uint32, b []byte) (State, error) {
	d := decoder{b: b}
	s := State{d.u32(), d.u32(), d.u64(), d.peer(), d.u64()}
	unpublished := family == 8 && (s.Phase == Preparing || s.Phase == Prepared || s.Phase == Draining || s.Phase == Aborted)
	if !d.done() || family > 9 || s.Phase < 1 || s.Phase > 9 || s.Reason > 7 || s.Generation == 0 && !unpublished || s.Phase == NoWriter && family != 0 && family != Storage || s.Phase == NoWriter && s.Peer != (Peer{}) || s.Phase != NoWriter && !s.Peer.Valid() {
		return State{}, ErrInvalid
	}
	return s, nil
}

func compareBlock(a, b Blocker) int {
	return cmp.Or(cmp.Compare(a.Object.ID.Issuer, b.Object.ID.Issuer), cmp.Compare(a.Object.ID.Serial, b.Object.ID.Serial), cmp.Compare(a.Object.Sub, b.Object.Sub), cmp.Compare(a.Owner.Node, b.Owner.Node), cmp.Compare(a.Owner.Boot, b.Owner.Boot), cmp.Compare(a.Family, b.Family), cmp.Compare(a.Generation, b.Generation), cmp.Compare(a.Reason, b.Reason))
}
func BlockerDigest(list []Blocker) Digest {
	rows := slices.Clone(list)
	slices.SortFunc(rows, compareBlock)
	var e encoder
	for _, r := range rows {
		e.block(r)
	}
	return sha256.Sum256(e)
}
func (p Page) Bytes() []byte {
	var e encoder
	e.u64(p.Version)
	e.u64(p.Next)
	e.u32(uint32(len(p.Blockers)))
	for _, r := range p.Blockers {
		e.block(r)
	}
	return e
}
func ParsePage(b []byte) (Page, error) {
	d := decoder{b: b}
	p := Page{Version: d.u64(), Next: d.u64()}
	seen := map[Blocker]bool{}
	for range d.count() {
		v := Blocker{d.ref(), d.peer(), d.u32(), d.u32(), d.u64()}
		if seen[v] || !v.valid() {
			return Page{}, ErrInvalid
		}
		seen[v] = true
		p.Blockers = append(p.Blockers, v)
	}
	if !d.done() || p.Version == 0 {
		return Page{}, ErrInvalid
	}
	return p, nil
}
func (v Blocker) valid() bool {
	return v.Object.ID.Valid() && v.Owner.Valid() && v.Generation != 0 && v.Family >= 1 && v.Family <= 9 && v.Reason <= 7
}
