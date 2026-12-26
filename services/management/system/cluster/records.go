// Package cluster implements MEMBER on a single owner event loop.
// The caller authenticates Portal sessions, supplies stable storage and ticks,
// and serializes all calls (including asynchronous delivery acknowledgements).
package cluster

import (
	"cmp"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"slices"
)

type ID = [16]byte

var (
	ErrInvalid  = errors.New("cluster: invalid record")
	ErrDenied   = errors.New("cluster: unauthorized or stale request")
	ErrAgain    = errors.New("cluster: retry after consensus progress")
	ErrDisk     = errors.New("cluster: missing, inconsistent or failed durable state")
	ErrNeedView = errors.New("cluster: fetch current view and verify")
	le          = binary.LittleEndian
)

type Member struct {
	Node              uint64
	Identity, Address string
	Voter, Initial    bool
}
type Manifest struct {
	Cluster ID
	Config  uint64
	Members []Member
}

func (m Manifest) normalize() (Manifest, error) {
	if m.Cluster == (ID{}) || m.Config == 0 || len(m.Members) > 1<<19 {
		return Manifest{}, ErrInvalid
	}
	m.Members = slices.Clone(m.Members)
	slices.SortFunc(m.Members, func(a, b Member) int { return cmp.Compare(a.Node, b.Node) })
	identities := map[string]bool{}
	var last uint64
	voters := 0
	for _, p := range m.Members {
		if p.Node <= last || p.Node >= ^uint64(0)-1 || p.Identity == "" || p.Address == "" || identities[p.Identity] {
			return Manifest{}, ErrInvalid
		}
		identities[p.Identity] = true
		last = p.Node
		if p.Voter {
			voters++
		}
	}
	if voters == 0 {
		return Manifest{}, ErrInvalid
	}
	return m, nil
}

func (m Manifest) member(node uint64) (Member, bool) {
	for _, p := range m.Members {
		if p.Node == node {
			return p, true
		}
	}
	return Member{}, false
}

// Digest binds pre-provisioned identities (including their trust-root reference),
// addresses and voter eligibility. A zero digest denotes an invalid manifest.
func (m Manifest) Digest() [32]byte {
	m, err := m.normalize()
	if err != nil {
		return [32]byte{}
	}
	b := append([]byte("GCM-manifest-v1"), m.Cluster[:]...)
	b = le.AppendUint64(b, m.Config)
	for _, p := range m.Members {
		b = le.AppendUint64(b, p.Node)
		for _, s := range []string{p.Identity, p.Address} {
			b = le.AppendUint64(b, uint64(len(s)))
			b = append(b, s...)
		}
		var flags byte
		if p.Voter {
			flags |= 1
		}
		if p.Initial {
			flags |= 2
		}
		b = append(b, flags)
	}
	return sha256.Sum256(b)
}

const (
	Register uint32 = iota + 1
	Approve
	Close
	Retire
	Switch
)

type Command struct {
	Command              uint32
	Node, ExpectedBoot   uint64
	Nonce                ID
	OldConfig, NewConfig uint64
}

func (c Command) valid() bool {
	if c.OldConfig == 0 || c.Command < Register || c.Command > Switch || (c.Command == Register) != (c.Nonce != ID{}) {
		return false
	}
	if c.Command == Switch {
		return c.Node == 0 && c.ExpectedBoot == 0 && c.NewConfig > c.OldConfig
	}
	return c.Node != 0 && c.NewConfig == 0 && (c.Command != Approve || c.ExpectedBoot == 0)
}

func (c Command) MarshalBinary() ([]byte, error) {
	if !c.valid() {
		return nil, ErrInvalid
	}
	b := le.AppendUint32([]byte("GCM1"), c.Command)
	b = le.AppendUint64(b, c.Node)
	b = le.AppendUint64(b, c.ExpectedBoot)
	b = append(b, c.Nonce[:]...)
	b = le.AppendUint64(b, c.OldConfig)
	return le.AppendUint64(b, c.NewConfig), nil
}

func ParseCommand(b []byte) (Command, error) {
	if len(b) != 56 || string(b[:4]) != "GCM1" {
		return Command{}, ErrInvalid
	}
	c := Command{le.Uint32(b[4:]), le.Uint64(b[8:]), le.Uint64(b[16:]), ID(b[24:40]), le.Uint64(b[40:]), le.Uint64(b[48:])}
	if !c.valid() {
		return Command{}, ErrInvalid
	}
	return c, nil
}

const (
	Allowed uint32 = iota + 1
	Closed
	Retired
)

type Record struct {
	Node, Boot, PreviousBoot uint64
	Nonce                    ID
	State                    uint32
}
type View struct {
	Cluster                  ID
	Config, Version, Applied uint64
	Members                  []Record
}

func (v View) find(id uint64) (int, bool) {
	return slices.BinarySearchFunc(v.Members, id, func(r Record, x uint64) int { return cmp.Compare(r.Node, x) })
}
func (v View) Lookup(id uint64) (Record, bool) {
	if i, found := v.find(id); found {
		return v.Members[i], true
	}
	return Record{}, false
}
func (v View) valid() bool {
	if v.Cluster == (ID{}) || v.Config == 0 || v.Version > v.Applied || len(v.Members) == 0 || uint64(len(v.Members)) > 0xffffffff {
		return false
	}
	var last uint64
	for _, r := range v.Members {
		if r.Node <= last || r.State < Allowed || r.State > Retired || r.Boot > v.Version || (r.Boot == 0) != (r.Nonce == ID{}) || r.PreviousBoot > r.Boot || r.Boot != 0 && r.Boot == r.PreviousBoot {
			return false
		}
		last = r.Node
	}
	return true
}
func (v View) MarshalBinary() ([]byte, error) {
	if !v.valid() {
		return nil, ErrInvalid
	}
	b := le.AppendUint32([]byte("GCV1"), 0)
	b = append(b, v.Cluster[:]...)
	for _, x := range []uint64{v.Config, v.Version, v.Applied} {
		b = le.AppendUint64(b, x)
	}
	b = le.AppendUint32(b, uint32(len(v.Members)))
	b = le.AppendUint32(b, 0)
	for _, r := range v.Members {
		b = le.AppendUint64(b, r.Node)
		b = le.AppendUint64(b, r.Boot)
		b = le.AppendUint64(b, r.PreviousBoot)
		b = append(b, r.Nonce[:]...)
		b = le.AppendUint32(b, r.State)
		b = le.AppendUint32(b, 0)
	}
	return b, nil
}

func ParseView(b []byte) (View, error) {
	if len(b) < 56 || string(b[:8]) != "GCV1\x00\x00\x00\x00" || le.Uint32(b[52:]) != 0 || uint64(len(b)-56) != uint64(le.Uint32(b[48:]))*48 {
		return View{}, ErrInvalid
	}
	v := View{Cluster: ID(b[8:24]), Config: le.Uint64(b[24:]), Version: le.Uint64(b[32:]), Applied: le.Uint64(b[40:])}
	for b = b[56:]; len(b) != 0; b = b[48:] {
		if le.Uint32(b[44:]) != 0 {
			return View{}, ErrInvalid
		}
		v.Members = append(v.Members, Record{le.Uint64(b), le.Uint64(b[8:]), le.Uint64(b[16:]), ID(b[24:40]), le.Uint32(b[40:])})
	}
	if !v.valid() {
		return View{}, ErrInvalid
	}
	return v, nil
}

// apply compares the original boot precondition before mutating anything.
// Failed or repeated proposals still consume their committed log index.
func (v *View) apply(c Command) bool {
	if c.OldConfig != v.Config {
		return false
	}
	i, found := v.find(c.Node)
	switch c.Command {
	case Switch:
		v.Config = c.NewConfig
	case Approve:
		if found {
			return false
		}
		v.Members = slices.Insert(v.Members, i, Record{Node: c.Node, State: Allowed})
	default:
		if !found {
			return false
		}
		r := &v.Members[i]
		if r.Boot != c.ExpectedBoot {
			return false
		}
		switch c.Command {
		case Register:
			if r.State != Allowed || r.Nonce == c.Nonce {
				return false
			}
			r.PreviousBoot, r.Boot, r.Nonce = r.Boot, v.Applied, c.Nonce
		case Close:
			if r.State != Allowed {
				return false
			}
			r.State = Closed
		case Retire:
			if r.State != Closed {
				return false
			}
			r.State = Retired
		default:
			return false
		}
	}
	v.Version = v.Applied
	return true
}
