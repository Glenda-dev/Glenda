// Package khi implements the shared Glenda KHI v1 wire format and host state.
// Hardware exits and hosted returns must be authenticated by the carrier.
package khi

import (
	"encoding/binary"
	"errors"
	"math"
)

var le = binary.LittleEndian
var ErrBoot = errors.New("invalid KHB1 boot block")

type Backend uint8

const (
	Hardware  Backend = 2
	Hosted    Backend = 3
	page              = 4096
	mandatory         = 15
	known             = 511
)

type Region struct {
	Base, Bytes  uint64
	Kind, Access uint32
	Generation   uint64
}

// Boot holds logical KHB1 fields. CPU numbers, flags and event sources follow
// from Affinity indices. No field is authority to install a mapping.
type Boot struct {
	Offered, Required, Instance, Generation          uint64
	Depth                                            uint16
	Self, CounterHz, Desc, Avail, Used, Pool, Events uint64
	Payload, PayloadBytes, CatalogGen                uint64
	Affinity                                         []uint64
	Regions                                          []Region
}

func (b Boot) Size() uint64 { return 160 + 32*uint64(len(b.Affinity)+len(b.Regions)) }

type span struct{ base, size uint64 }

func (s span) valid() bool            { return s.size != 0 && s.base <= math.MaxUint64-s.size }
func (s span) intersects(t span) bool { return s.base < t.base+t.size && t.base < s.base+s.size }

func (b Boot) contains(s span, kind, access uint32) bool {
	if !s.valid() {
		return false
	}
	for _, r := range b.Regions {
		if r.Kind == kind && r.Access&access == access && r.Base <= s.base && r.Base+r.Bytes >= s.base+s.size {
			return true
		}
	}
	return false
}

func (b Boot) reserved() [7]span {
	n := uint64(b.Depth)
	return [7]span{{b.Self, b.Size()}, {b.Desc, 16 * n}, {b.Avail, 4 + 2*n}, {b.Used, 4 + 8*n}, {b.Pool, 64 * n}, {b.Events, 64 * uint64(len(b.Affinity))}, {b.Payload, b.PayloadBytes}}
}

func (b Boot) validate(mode Backend) error {
	n := len(b.Affinity)
	if mode != Hardware && mode != Hosted || n < 1 || n > 8 || len(b.Regions) < 1 || len(b.Regions) > 256 ||
		b.Instance == 0 || b.Generation == 0 || b.CounterHz == 0 || b.Depth < 8 || b.Depth > 256 || b.Depth&(b.Depth-1) != 0 ||
		b.Required&mandatory != mandatory || b.Required&^known != 0 || b.Required&^b.Offered != 0 ||
		(b.Required&256 != 0) != (n > 1) || (b.Offered&256 != 0) != (n > 1) || (b.PayloadBytes == 0 && b.Payload != 0) {
		return ErrBoot
	}
	for i, a := range b.Affinity {
		if mode == Hardware && a&^0xff00ffffff != 0 {
			return ErrBoot
		}
		for _, prev := range b.Affinity[:i] {
			if a == prev {
				return ErrBoot
			}
		}
	}
	var end uint64
	for _, r := range b.Regions {
		if r.Base < end || !(span{r.Base, r.Bytes}).valid() || (r.Base|r.Bytes)%page != 0 || r.Generation == 0 || r.Access == 0 || r.Access&^7 != 0 {
			return ErrBoot
		}
		switch r.Kind {
		case 1:
			if mode == Hosted && r.Access&6 == 6 {
				return ErrBoot
			}
		case 2, 4:
			if r.Access != 1 {
				return ErrBoot
			}
		case 3:
			if r.Access != 3 {
				return ErrBoot
			}
		case 5:
			if r.Access&4 != 0 {
				return ErrBoot
			}
		case 6:
			if r.Access != 5 {
				return ErrBoot
			}
		default:
			return ErrBoot
		}
		end = r.Base + r.Bytes
	}
	areas := b.reserved()
	for i, s := range areas {
		if s.size == 0 {
			continue
		}
		if s.base%page != 0 || s.size > math.MaxUint64-(page-1) {
			return ErrBoot
		}
		s.size = (s.size + page - 1) &^ (page - 1)
		if !b.contains(s, [7]uint32{2, 3, 3, 4, 3, 4, 2}[i], 1) {
			return ErrBoot
		}
		for _, prev := range areas[:i] {
			if s.intersects(prev) {
				return ErrBoot
			}
		}
		areas[i] = s
	}
	return nil
}

func putWords(p []byte, values ...uint64) {
	for i, v := range values {
		le.PutUint64(p[i*8:], v)
	}
}

// Encode emits total bytes. The installer must zero the rest of each page.
func (b Boot) Encode(mode Backend) ([]byte, error) {
	if err := b.validate(mode); err != nil {
		return nil, err
	}
	p := make([]byte, b.Size())
	copy(p, "KHB1")
	le.PutUint16(p[4:], 1)
	le.PutUint32(p[8:], uint32(len(p)))
	le.PutUint16(p[12:], uint16(len(b.Affinity)))
	le.PutUint16(p[14:], uint16(len(b.Regions)))
	putWords(p[16:], b.Offered, b.Required, b.Instance, b.Generation)
	le.PutUint16(p[48:], 183)
	p[50] = 12
	le.PutUint16(p[52:], b.Depth)
	putWords(p[56:], b.Self, b.CounterHz)
	le.PutUint32(p[72:], 160)
	le.PutUint32(p[76:], uint32(160+32*len(b.Affinity)))
	putWords(p[80:], b.Desc, b.Avail, b.Used, b.Pool, 64*uint64(b.Depth), b.Events, 64*uint64(len(b.Affinity)), b.Payload, b.PayloadBytes, b.CatalogGen)
	off := 160
	for i, a := range b.Affinity {
		var flags uint64
		if i == 0 {
			flags = 1
		}
		putWords(p[off:], uint64(i), a, 64+uint64(i), flags)
		off += 32
	}
	for _, r := range b.Regions {
		putWords(p[off:], r.Base, r.Bytes, uint64(r.Kind)|uint64(r.Access)<<32, r.Generation)
		off += 32
	}
	return p, nil
}

// Decode accepts exactly X1 bytes from a stable snapshot at X0.
func Decode(mode Backend, self uint64, p []byte) (Boot, error) {
	if len(p) < 160 || string(p[:4]) != "KHB1" || le.Uint32(p[4:]) != 1 || uint64(le.Uint32(p[8:])) != uint64(len(p)) {
		return Boot{}, ErrBoot
	}
	n, m := int(le.Uint16(p[12:])), int(le.Uint16(p[14:]))
	u := func(i int) uint64 { return le.Uint64(p[i:]) }
	if n < 1 || n > 8 || m < 1 || m > 256 || len(p) != 160+32*(n+m) || le.Uint32(p[48:]) != 183+12<<16 || le.Uint16(p[54:]) != 0 ||
		u(56) != self || le.Uint32(p[72:]) != 160 || le.Uint32(p[76:]) != uint32(160+32*n) ||
		u(112) != 64*uint64(le.Uint16(p[52:])) || u(128) != 64*uint64(n) {
		return Boot{}, ErrBoot
	}
	b := Boot{Offered: u(16), Required: u(24), Instance: u(32), Generation: u(40), Depth: le.Uint16(p[52:]), Self: self, CounterHz: u(64),
		Desc: u(80), Avail: u(88), Used: u(96), Pool: u(104), Events: u(120), Payload: u(136), PayloadBytes: u(144), CatalogGen: u(152)}
	off := 160
	for i := 0; i < n; i++ {
		if u(off) != uint64(i) || u(off+16) != 64+uint64(i) || u(off+24) > 1 || (u(off+24) == 1) != (i == 0) {
			return Boot{}, ErrBoot
		}
		b.Affinity = append(b.Affinity, u(off+8))
		off += 32
	}
	for i := 0; i < m; i++ {
		b.Regions = append(b.Regions, Region{u(off), u(off + 8), le.Uint32(p[off+16:]), le.Uint32(p[off+20:]), u(off + 24)})
		off += 32
	}
	if err := b.validate(mode); err != nil {
		return Boot{}, err
	}
	return b, nil
}
