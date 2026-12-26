package migration

import (
	"encoding/binary"
	"slices"

	"glenda/services/network/portal"
)

const HeaderSize = 64

type Record struct {
	Kind        uint16
	Owner       Ref
	Generation  uint64
	Part, Parts uint32
	Cut         uint64
	Entries     []any
}
type wireHeader struct {
	Magic                         [4]byte
	Kind, Flags                   uint16
	Owner                         Ref
	Generation                    uint64
	Part, Parts, Count, BodyBytes uint32
	Cut                           uint64
}

func (h wireHeader) valid() bool {
	if h.Magic != [4]byte{'G', 'M', 'G', '1'} || h.Flags != 0 || !h.Owner.ID.Valid() || h.Generation == 0 || h.Cut == 0 || h.Part >= h.Parts || h.Kind < 1 || h.Kind > 14 || h.BodyBytes > portal.MaxRecord-HeaderSize {
		return false
	}
	if (h.Kind == ThreadKind || h.Kind == MapKind || h.Kind == ExecutionKind || h.Kind == PipeKind) && (h.Count != 1 || h.Parts != 1) {
		return false
	}
	return true
}
func addFixed(b []byte, v any) ([]byte, error) {
	if binary.Size(v) < 0 || binary.Size(v) > portal.MaxRecord-len(b) {
		return nil, ErrInvalid
	}
	return binary.Append(b, le, v)
}
func addEntry(b []byte, v any) ([]byte, error) {
	var err error
	switch e := v.(type) {
	case Thread:
		if b, err = addFixed(b, e.ThreadPrefix); err != nil || len(e.Extension) > portal.MaxRecord-len(b) {
			return nil, ErrInvalid
		}
		return append(b, e.Extension...), nil
	case Data:
		if len(e.Bytes) > portal.MaxRecord-len(b)-12 {
			return nil, ErrInvalid
		}
		b = le.AppendUint64(b, e.Offset)
		b = le.AppendUint32(b, uint32(len(e.Bytes)))
		return append(b, e.Bytes...), nil
	case Handle:
		if b, err = addFixed(b, e.HandlePrefix); err != nil {
			return nil, err
		}
		b = le.AppendUint16(b, uint16(len(e.Protocol)))
		b = append(b, e.Protocol...)
		return addFixed(le.AppendUint32(b, uint32(len(e.Methods))), e.Methods)
	case Wait:
		if b, err = addFixed(b, e.WaitPrefix); err != nil || len(e.Detail) > portal.MaxRecord-len(b)-4 {
			return nil, ErrInvalid
		}
		return append(le.AppendUint32(b, uint32(len(e.Detail))), e.Detail...), nil
	case Progress:
		if b, err = addFixed(b, e.ProgressPrefix); err != nil {
			return nil, err
		}
		return addFixed(le.AppendUint32(b, uint32(len(e.Lengths))), e.Lengths)
	default:
		return addFixed(b, v)
	}
}
func (r Record) MarshalBinary() ([]byte, error) {
	h := wireHeader{Magic: [4]byte{'G', 'M', 'G', '1'}, Kind: r.Kind, Owner: r.Owner, Generation: r.Generation, Part: r.Part, Parts: r.Parts, Count: uint32(len(r.Entries)), Cut: r.Cut}
	if !h.valid() || len(r.Entries) > portal.MaxRecord/8 {
		return nil, ErrInvalid
	}
	b := make([]byte, HeaderSize)
	for _, v := range r.Entries {
		if !validEntry(r.Kind, v) {
			return nil, ErrInvalid
		}
		var e error
		if b, e = addEntry(b, v); e != nil {
			return nil, e
		}
	}
	h.BodyBytes = uint32(len(b) - HeaderSize)
	if _, err := binary.Encode(b, le, h); err != nil {
		return nil, err
	}
	return b, nil
}

type decoder struct {
	b   []byte
	bad bool
}

func (d *decoder) take(n uint64) []byte {
	if d.bad || n > uint64(len(d.b)) {
		d.bad = true
		return nil
	}
	b := d.b[:n:n]
	d.b = d.b[n:]
	return b
}
func (d *decoder) fixed(v any) {
	if d.bad {
		return
	}
	n, e := binary.Decode(d.b, le, v)
	if e != nil {
		d.bad = true
		return
	}
	d.b = d.b[n:]
}
func (d *decoder) n() uint32 { var n uint32; d.fixed(&n); return n }
func (d *decoder) list() uint32 {
	n := d.n()
	if n > 1024 {
		d.bad = true
		return 0
	}
	return n
}
func fixed[T any](d *decoder) T { var v T; d.fixed(&v); return v }
func (d *decoder) entry(k uint16) any {
	switch k {
	case ManifestKind:
		return fixed[Manifest](d)
	case ExecutionKind:
		return fixed[Execution](d)
	case DirectoryKind:
		return fixed[Directory](d)
	case ThreadKind:
		p := fixed[ThreadPrefix](d)
		return Thread{p, slices.Clone(d.take(p.Context.ExtBytes))}
	case MapKind:
		return fixed[Mapping](d)
	case DataKind:
		return Data{fixed[uint64](d), slices.Clone(d.take(uint64(d.n())))}
	case HandleKind:
		p := fixed[HandlePrefix](d)
		name := string(d.take(uint64(fixed[uint16](d))))
		methods := make([]uint32, d.list())
		d.fixed(methods)
		return Handle{p, name, methods}
	case FDKind:
		return fixed[Descriptor](d)
	case WaitKind:
		return Wait{fixed[WaitPrefix](d), slices.Clone(d.take(uint64(d.n())))}
	case ProgressKind:
		p := fixed[ProgressPrefix](d)
		lengths := make([]uint64, d.list())
		d.fixed(lengths)
		return Progress{p, lengths}
	case ClaimKind:
		return fixed[Claim](d)
	case InterestKind:
		return fixed[Interest](d)
	case PipeKind:
		return fixed[Pipe](d)
	case IndexKind:
		return fixed[Index](d)
	}
	d.bad = true
	return nil
}
func recordHeader(b []byte) (wireHeader, error) {
	var h wireHeader
	n, e := binary.Decode(b, le, &h)
	if e != nil || n != HeaderSize || !h.valid() || int(h.BodyBytes) > len(b)-HeaderSize {
		return wireHeader{}, ErrInvalid
	}
	return h, nil
}
func ParseRecord(b []byte) (Record, error) {
	h, e := recordHeader(b)
	if e != nil || len(b) != HeaderSize+int(h.BodyBytes) {
		return Record{}, ErrInvalid
	}
	d := decoder{b: b[HeaderSize:]}
	r := Record{Kind: h.Kind, Owner: h.Owner, Generation: h.Generation, Part: h.Part, Parts: h.Parts, Cut: h.Cut}
	for i := uint32(0); i < h.Count; i++ {
		v := d.entry(h.Kind)
		if d.bad || !validEntry(h.Kind, v) {
			return Record{}, ErrInvalid
		}
		r.Entries = append(r.Entries, v)
	}
	if d.bad || len(d.b) != 0 {
		return Record{}, ErrInvalid
	}
	return r, nil
}

// Target holds trusted loader facts. Check must verify the user ranges,
// executable mappings, PC/point agreement and active extension layout,
// including the selected XSAVE components. A wire record cannot grant them.
type Target struct {
	Image, Space                         ID
	ImageGen, Machine, ExtKind, ExtBytes uint64
	Build, CPUProfile                    Digest
	Check                                func(Thread) bool
}

func (t Target) accept(v Thread) bool {
	return t.Check != nil && v.Image == t.Image && v.Space == t.Space && v.ImageGen == t.ImageGen && v.Build == t.Build && v.CPUProfile == t.CPUProfile && v.Context.Machine == t.Machine && v.Context.ExtKind == t.ExtKind && v.Context.ExtBytes == t.ExtBytes && t.Check(v)
}
func (q Request) Thread(data []byte, target Target) (Thread, error) {
	s, ok := q.Body.(StageThread)
	if !ok || !q.Valid() || !s.Context.Matches(data) {
		return Thread{}, ErrInvalid
	}
	r, e := ParseRecord(data)
	if e != nil || r.Kind != ThreadKind || r.Cut != s.MapSeq || r.Generation != q.Expected || r.Owner != q.Object {
		return Thread{}, ErrInvalid
	}
	t := r.Entries[0].(Thread)
	if !target.accept(t) {
		return Thread{}, ErrInvalid
	}
	return t, nil
}
func (q Request) Mapping(data []byte) (Mapping, error) {
	if !q.Valid() {
		return Mapping{}, ErrInvalid
	}
	var b Block
	var cut uint64
	switch s := q.Body.(type) {
	case PrepareMap:
		b, cut = s.Entry, s.MapSeq
	case PublishMap:
		b, cut = s.Entry, s.MapSeq
	default:
		return Mapping{}, ErrInvalid
	}
	if !b.Matches(data) {
		return Mapping{}, ErrInvalid
	}
	r, e := ParseRecord(data)
	if e != nil || r.Kind != MapKind || r.Cut != cut || r.Owner != q.Object {
		return Mapping{}, ErrInvalid
	}
	if s, ok := q.Body.(PublishMap); ok {
		if s.NewGen != r.Generation {
			return Mapping{}, ErrInvalid
		}
	} else if r.Generation != q.Expected && (q.Expected == ^uint64(0) || r.Generation != q.Expected+1) {
		return Mapping{}, ErrInvalid
	}
	return r.Entries[0].(Mapping), nil
}
