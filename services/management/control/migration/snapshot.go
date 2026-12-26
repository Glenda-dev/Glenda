package migration

import (
	"cmp"
	"slices"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

const (
	ProcessSchema = "glenda.move.Process@1.0.0"
	SpaceSchema   = "glenda.move.Space@1.0.0"
	FilesSchema   = "glenda.move.Files@1.0.0"
	WaitSchema    = "glenda.move.Wait@1.0.0"
)

func schemaAllows(schema string, kind uint16) bool {
	if kind == 14 {
		return schema == ProcessSchema || schema == SpaceSchema || schema == FilesSchema || schema == WaitSchema
	}
	switch schema {
	case ProcessSchema:
		return kind == 2 || kind == 3 || kind == 7
	case SpaceSchema:
		return kind == 5 || kind == 6
	case FilesSchema:
		return kind == 8
	case WaitSchema:
		return kind >= 9 && kind <= 13
	default:
		return false
	}
}

// Snapshot is a local pre-reservation, independent of the received
// manifest. Check resolves all authenticated external references and
// verifies coverage, the admitted FD/Port tables and the real service
// records. It must not publish state. Owner verifies the stream digest.
type Snapshot struct {
	Schema                         string
	Root                           Ref
	Generation, Cut, ReservedBytes uint64
	Check                          func([]Record) bool
}

func (s Snapshot) Validate(t control.Transfer, blocks [][]byte) bool {
	if s.Schema != t.Schema || s.Generation == ^uint64(0) || t.NewGen != s.Generation+1 || s.Check == nil {
		return false
	}
	records, err := s.Decode(blocks)
	return err == nil && s.Check(records)
}
func order(a, b Manifest) int {
	return cmp.Or(cmp.Compare(a.Kind, b.Kind), cmp.Compare(a.Owner.ID.Issuer, b.Owner.ID.Issuer), cmp.Compare(a.Owner.ID.Serial, b.Owner.ID.Serial), cmp.Compare(a.Owner.Sub, b.Owner.Sub))
}

type extent struct{ start, end uint64 }
type group struct {
	owner Ref
	kind  uint16
}
type identity struct {
	group
	detail any
}

func (s Snapshot) Decode(blocks [][]byte) ([]Record, error) {
	if !s.Root.ID.Valid() || s.Generation == 0 || s.Cut == 0 || !schemaAllows(s.Schema, IndexKind) {
		return nil, ErrInvalid
	}
	var records []Record
	var wanted []Manifest
	var left = s.ReservedBytes
	for _, b := range blocks {
		if len(b) == 0 || uint64(len(b)) > left || len(b) > portal.MaxRecord {
			return nil, ErrInvalid
		}
		left -= uint64(len(b))
		for len(b) != 0 {
			h, e := recordHeader(b)
			if e != nil || h.Cut != s.Cut {
				return nil, ErrInvalid
			}
			n := HeaderSize + int(h.BodyBytes)
			r, e := ParseRecord(b[:n])
			if e != nil {
				return nil, e
			}
			b = b[n:]
			if r.Kind == ManifestKind {
				if r.Owner != s.Root || r.Generation != s.Generation || int(r.Part) != len(records) || len(records) != 0 && records[0].Parts != r.Parts {
					return nil, ErrInvalid
				}
				for _, v := range r.Entries {
					item := v.(Manifest)
					if !schemaAllows(s.Schema, item.Kind) || len(wanted) > 0 && order(wanted[len(wanted)-1], item) >= 0 {
						return nil, ErrInvalid
					}
					wanted = append(wanted, item)
				}
			}
			records = append(records, r)
		}
	}
	if len(records) == 0 || records[0].Kind != ManifestKind {
		return nil, ErrInvalid
	}
	next := int(records[0].Parts)
	if next > len(records) {
		return nil, ErrInvalid
	}
	for _, r := range records[:next] {
		if r.Kind != ManifestKind {
			return nil, ErrInvalid
		}
	}
	seen := make(map[identity]bool)
	ranges := make(map[group][]extent)
	for _, m := range wanted {
		var count uint64
		for i := uint32(0); i < m.Parts; i++ {
			if next >= len(records) {
				return nil, ErrInvalid
			}
			r := records[next]
			next++
			if r.Kind != m.Kind || r.Owner != m.Owner || r.Generation != m.Generation || r.Part != i || r.Parts != m.Parts {
				return nil, ErrInvalid
			}
			count += uint64(len(r.Entries))
			g := group{m.Owner, m.Kind}
			for _, value := range r.Entries {
				var key any
				switch e := value.(type) {
				case Execution, Pipe:
					key = 0
				case Directory:
					key = e.Thread
				case Mapping:
					g.owner = s.Root
					ranges[g] = append(ranges[g], extent{e.Start, e.Start + e.Length})
				case Data:
					ranges[g] = append(ranges[g], extent{e.Offset, e.Offset + uint64(len(e.Bytes))})
				case Handle:
					key = e.Handle
				case Descriptor:
					key = e.FD
				case Wait:
					key = e.Operation
				case Progress:
					key = e.Operation
				case Claim:
					key = struct {
						session    Ref
						gen, claim uint64
						ordinal    uint32
					}{e.Session, e.SessionGen, e.Claim, e.Ordinal}
				case Interest:
					key = struct {
						op      Op
						ordinal uint32
					}{e.Operation, e.Ordinal}
				case Index:
					key = e
				}
				if key != nil {
					k := identity{g, key}
					if seen[k] {
						return nil, ErrInvalid
					}
					seen[k] = true
				}
			}
		}
		if count != m.Entries {
			return nil, ErrInvalid
		}
	}
	if next != len(records) {
		return nil, ErrInvalid
	}
	for _, list := range ranges {
		slices.SortFunc(list, func(a, b extent) int { return cmp.Compare(a.start, b.start) })
		for i := 1; i < len(list); i++ {
			if list[i].start < list[i-1].end {
				return nil, ErrInvalid
			}
		}
	}
	return records, nil
}
