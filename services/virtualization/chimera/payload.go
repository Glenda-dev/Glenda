// Package chimera manages approved execution plans and private per-instance
// lifecycle state. The IDL proxy must resolve authority before calling it.
package chimera

import (
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"math"
	"slices"

	"glenda/services/virtualization/chimera/khi"
)

var ErrPayload = errors.New("invalid or unapproved KHP1 payload")
var little = binary.LittleEndian

type Approval struct {
	Digest       [32]byte
	Length       uint64
	Backend      khi.Backend
	CPUs         uint32
	CoreFeatures uint64
	// Exact approved address and memory length of each RX, R and RW frame.
	Frames [3]Range
}

type Range struct{ Base, Bytes uint64 }

func (r Range) end() uint64           { return r.Base + r.Bytes }
func (r Range) valid() bool           { return r.Bytes != 0 && r.Base <= math.MaxUint64-r.Bytes }
func (r Range) overlaps(s Range) bool { return r.Base < s.end() && s.Base < r.end() }

type Payload struct {
	approval                                   Approval
	data                                       []byte
	file                                       [3]Range
	entry, stack, tls, stride, bind, bindBytes uint64
}

func (p *Payload) Entry() uint64      { return p.approval.Frames[0].Base + p.entry }
func (p *Payload) StackBytes() uint64 { return p.stack }

// OpenPayload snapshots file bytes before verification. No executable or
// externally visible mapping is created by parsing the approved snapshot.
func OpenPayload(file []byte, approved Approval) (*Payload, error) {
	if len(file) < 176 || approved.Length != uint64(len(file)) || approved.CPUs == 0 || approved.CPUs > 8 ||
		approved.Backend != khi.Hardware && approved.Backend != khi.Hosted {
		return nil, ErrPayload
	}
	b := slices.Clone(file)
	u := func(pos int) uint64 { return little.Uint64(b[pos:]) }
	if sha256.Sum256(b) != approved.Digest || u(0) != 0x13150484b || u(8) != 183|uint64(approved.Backend)<<16|12<<32 ||
		u(16) != uint64(len(b)) || u(24)%4 != 0 || u(72)&^approved.CoreFeatures != 0 {
		return nil, ErrPayload
	}
	p := &Payload{approval: approved, data: b, entry: u(24), stack: u(32), tls: u(40), stride: u(48), bind: u(56), bindBytes: u(64)}
	var ordered []Range
	for i, frame := range approved.Frames {
		off := 80 + 32*i
		f := Range{u(off + 8), u(off + 16)}
		if !frame.valid() || (frame.Base|frame.Bytes|f.Base)%4096 != 0 || frame.Base != u(off) || frame.Bytes != u(off+24) || f.Bytes > frame.Bytes {
			return nil, ErrPayload
		}
		for _, prior := range approved.Frames[:i] {
			if frame.overlaps(prior) {
				return nil, ErrPayload
			}
		}
		if f.Bytes != 0 {
			if !f.valid() || f.Base < 176 || f.end() > approved.Length {
				return nil, ErrPayload
			}
			ordered = append(ordered, f)
		}
		p.file[i] = f
	}
	slices.SortFunc(ordered, func(a, b Range) int {
		if a.Base < b.Base {
			return -1
		}
		if a.Base > b.Base {
			return 1
		}
		return 0
	})
	last := uint64(176)
	for _, f := range ordered {
		if f.Base < last {
			return nil, ErrPayload
		}
		for _, v := range b[last:f.Base] {
			if v != 0 {
				return nil, ErrPayload
			}
		}
		last = f.end()
	}
	if last != approved.Length || p.file[0].Bytes < 4 || p.entry > p.file[0].Bytes-4 {
		return nil, ErrPayload
	}
	if approved.Backend == khi.Hardware {
		if p.stack|p.tls|p.stride|p.bind|p.bindBytes != 0 {
			return nil, ErrPayload
		}
	} else {
		ro, rw := approved.Frames[1], approved.Frames[2]
		if p.stack < 16384 || p.stack > math.MaxUint64-4095 || p.tls%16 != 0 || p.stride == 0 || p.stride%16 != 0 ||
			p.tls < p.file[2].Bytes || p.tls > rw.Bytes || p.stride > (rw.Bytes-p.tls)/uint64(approved.CPUs) ||
			p.bind%8 != 0 || p.bindBytes%8 != 0 || p.bind < p.file[1].Bytes || p.bind > ro.Bytes ||
			p.bindBytes > ro.Bytes-p.bind || p.bindBytes < 64+32*(4+2*uint64(approved.CPUs)) {
			return nil, ErrPayload
		}
		p.stack = (p.stack + 4095) &^ 4095
	}
	return p, nil
}

// Load initializes one already reserved, uniquely held frame. The owner
// publishes final protections and synchronizes code only after all loads.
func (p *Payload) Load(index int, dst []byte) error {
	if index < 0 || index >= 3 || uint64(len(dst)) != p.approval.Frames[index].Bytes {
		return ErrPayload
	}
	f := p.file[index]
	clear(dst)
	if f.Bytes != 0 {
		copy(dst, p.data[f.Base:f.end()])
	}
	return nil
}

// Role is a preinstalled local handle checked by the trusted supervisor.
// The local query role has no handle until StartInfo is available.
type Role struct {
	Kind, Index               uint32
	Local, Rights, Generation uint64
}

// Bind writes the private KHS1 record and a read-only copy of KHB1 into
// the R frame before publication. Input handles must already be installed.
func (p *Payload) Bind(ro []byte, b khi.Boot, roles []Role) error {
	if p.approval.Backend != khi.Hosted || uint64(len(ro)) != p.approval.Frames[1].Bytes ||
		len(b.Affinity) != int(p.approval.CPUs) || uint64(len(roles)) > (p.bindBytes-64)/32 ||
		len(roles) > (math.MaxUint32-64)/32 || b.Size() > uint64(len(ro))-p.bind-p.bindBytes {
		return ErrPayload
	}
	block, err := b.Encode(khi.Hosted)
	if err != nil {
		return err
	}
	seen := make(map[[2]uint32]bool)
	for _, r := range roles {
		key := [2]uint32{r.Kind, r.Index}
		if seen[key] || r.Generation == 0 || r.Kind < 1 || r.Kind > 7 || r.Kind <= 2 && r.Index >= p.approval.CPUs ||
			r.Kind >= 3 && r.Kind != 5 && r.Index != 0 || (r.Local == 0) != (r.Kind == 7) {
			return ErrPayload
		}
		want := [8]uint64{0, 1<<11 | 1<<15, 1<<12 | 1<<13, 1 << 10, 1 << 10, 1 << 10, 1 << 10, 1}
		if r.Rights != want[r.Kind] {
			return ErrPayload
		}
		seen[key] = true
	}
	for kind := uint32(1); kind <= 7; kind++ {
		if kind == 5 {
			continue
		}
		count := uint32(1)
		if kind < 3 {
			count = p.approval.CPUs
		}
		for i := uint32(0); i < count; i++ {
			if !seen[[2]uint32{kind, i}] {
				return ErrPayload
			}
		}
	}
	dst := ro[p.bind:]
	clear(dst)
	set := func(off int, w uint64) { little.PutUint64(dst[off:], w) }
	set(0, 0x13153484b)
	set(8, uint64(64+32*len(roles))|uint64(len(roles))<<32)
	set(16, b.Instance)
	set(24, b.Generation)
	set(32, p.approval.Frames[1].Base+p.bind+p.bindBytes)
	set(40, b.Size())
	set(48, p.approval.Frames[2].Base+p.tls)
	set(56, p.stride)
	for i, r := range roles {
		off := 64 + 32*i
		set(off, uint64(r.Kind)|uint64(r.Index)<<32)
		set(off+8, r.Local)
		set(off+16, r.Rights)
		set(off+24, r.Generation)
	}
	copy(dst[p.bindBytes:], block)
	return nil
}
