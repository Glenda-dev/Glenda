package migration

import (
	"cmp"
	"crypto/sha256"
	"encoding/binary"
	"slices"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// HandleScope names the process-wide handle relation. A local session,
// hardware capability, thread slot or transport identifier is never a key.
type HandleScope struct {
	Root                    Ref
	Actor, Partition        ID
	Generation, ClientEpoch uint64
}

// HandleGroup describes aliases of one previously authorized binding. Only
// the local issuer may provision it. Reconstructing a binding is not a grant.
type HandleGroup struct {
	Numbers []uint64
	Binding portal.Binding
}

type handleSlot struct {
	number uint64
	group  int
}

type HandleTable struct {
	scope  HandleScope
	groups []portal.Binding
	slots  []handleSlot
	seal   Digest
}

// NewHandleTable validates and owns a complete cut once. Repeated aliases
// share the immutable protocol and method ceiling. Snapshot order and the
// cut digest are independent of the issuer's grouping or insertion order.
func NewHandleTable(scope HandleScope, groups []HandleGroup) (*HandleTable, error) {
	if !scope.Root.ID.Valid() || !scope.Actor.Valid() || !scope.Partition.Valid() ||
		scope.Generation == 0 || scope.ClientEpoch == 0 || len(groups) == 0 {
		return nil, ErrInvalid
	}
	n := 0
	for _, g := range groups {
		if len(g.Numbers) == 0 || len(g.Numbers) > int(^uint(0)>>1)-n {
			return nil, ErrInvalid
		}
		n += len(g.Numbers)
	}
	t := &HandleTable{scope: scope, groups: make([]portal.Binding, len(groups)), slots: make([]handleSlot, 0, n)}
	codes := make([]Digest, len(groups))
	for i, g := range groups {
		b := g.Binding
		if ID(b.Actor) != scope.Actor || ID(b.Partition) != scope.Partition {
			return nil, control.ErrDenied
		}
		wire, err := b.MarshalBinary()
		if err != nil {
			return nil, ErrInvalid
		}
		codes[i] = sha256.Sum256(wire)
		b.Methods = slices.Clone(b.Methods)
		t.groups[i] = b
		for _, h := range g.Numbers {
			if h == 0 {
				return nil, ErrInvalid
			}
			t.slots = append(t.slots, handleSlot{h, i})
		}
	}
	slices.SortFunc(t.slots, func(a, b handleSlot) int { return cmp.Compare(a.number, b.number) })
	h := sha256.New()
	header, err := binary.Append([]byte("glenda.move.Process/handles-v1"), le, scope)
	if err != nil {
		return nil, err
	}
	h.Write(header)
	var buf [40]byte
	for i, s := range t.slots {
		if i > 0 && t.slots[i-1].number == s.number {
			return nil, ErrInvalid
		}
		le.PutUint64(buf[:], s.number)
		copy(buf[8:], codes[s.group][:])
		h.Write(buf[:])
	}
	h.Sum(t.seal[:0])
	return t, nil
}

func (t *HandleTable) Seal() Digest { return t.seal }
func (t *HandleTable) Len() int     { return len(t.slots) }

// Resolve proposes a new BIND from the actual caller's local view.
// The owner still checks the active branch, generation and object state.
func (t *HandleTable) Resolve(actor, partition ID, number uint64, method uint32) (portal.Binding, error) {
	if actor != t.scope.Actor || partition != t.scope.Partition || method == 0 {
		return portal.Binding{}, control.ErrDenied
	}
	i, ok := slices.BinarySearchFunc(t.slots, number, func(s handleSlot, h uint64) int { return cmp.Compare(s.number, h) })
	if !ok {
		return portal.Binding{}, control.ErrDenied
	}
	b := t.groups[t.slots[i].group]
	if _, ok := slices.BinarySearch(b.Methods, method); !ok {
		return portal.Binding{}, control.ErrDenied
	}
	b.Methods = slices.Clone(b.Methods)
	return b, nil
}

// Handle returns one GMG1 kind-7 entry for a service evacuation. Normal
// thread movement includes only the already-verified Seal in its plan.
func (t *HandleTable) Handle(index int) (Handle, error) {
	if index < 0 || index >= len(t.slots) {
		return Handle{}, ErrInvalid
	}
	s := t.slots[index]
	b := t.groups[s.group]
	return Handle{HandlePrefix: HandlePrefix{Handle: s.number, Object: Ref{ID: ID(b.Object.ID), Sub: b.Object.Sub},
		Branch: ID(b.Branch), BranchGen: b.BranchGen, OwnerGen: b.OwnerGen}, Protocol: b.Protocol, Methods: slices.Clone(b.Methods)}, nil
}
