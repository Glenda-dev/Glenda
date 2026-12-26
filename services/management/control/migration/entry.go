package migration

import (
	"encoding/binary"
	"regexp"
)

const (
	ManifestKind uint16 = iota + 1
	ExecutionKind
	DirectoryKind
	ThreadKind
	MapKind
	DataKind
	HandleKind
	FDKind
	WaitKind
	ProgressKind
	ClaimKind
	InterestKind
	PipeKind
	IndexKind
)

type Manifest struct {
	Kind, Reserved      uint16
	Parts               uint32
	Owner               Ref
	Generation, Entries uint64
}
type Execution struct {
	Image                          ID
	ImageGen                       uint64
	Space                          ID
	Group, Handles, UnixTask       Ref
	ClientEpoch, NextSerial, Flags uint64
}
type Directory struct {
	Thread          Ref
	RunGen          uint64
	Location        Peer
	State, Reserved uint32
	Wait            Ref
}
type Context struct {
	Machine, PC, SP, TLS0, TLS1, UserFlags, ExtKind, ExtBytes uint64
	Reg                                                       [32]uint64
	Reserved                                                  [4]uint64
}
type ThreadPrefix struct {
	Image             ID
	ImageGen          uint64
	Space             ID
	Build, CPUProfile Digest
	Point             uint64
	Reason, Reserved  uint32
	Context           Context
}
type Thread struct {
	ThreadPrefix
	Extension []byte
}
type Mapping struct {
	Start, Length    uint64
	Backing          Ref
	Offset           uint64
	Current, Ceiling uint32
	Layout           uint64
	Policy, Reserved uint32
}
type Data struct {
	Offset uint64
	Bytes  []byte
}
type HandlePrefix struct {
	Handle              uint64
	Object              Ref
	Branch              ID
	BranchGen, OwnerGen uint64
}
type Handle struct {
	HandlePrefix
	Protocol string
	Methods  []uint32
}
type Descriptor struct {
	FD      int32
	Flags   uint32
	SlotGen uint64
	Opened  Ref
	Grant   ID
}
type WaitPrefix struct {
	Thread           Ref
	Operation        Op
	RouteGen         uint64
	Port, Area       Ref
	AreaOffset       uint64
	AreaSize         uint32
	Method, Protocol uint16
	Stage, TimeMode  uint32
	Time             uint64
	Clock            Ref
}
type Wait struct {
	WaitPrefix
	Detail []byte
}
type ProgressPrefix struct {
	Operation                              Op
	Opened, Data                           Ref
	Position, Requested, Effect, Delivered uint64
	Flags, Reserved                        uint32
}
type Progress struct {
	ProgressPrefix
	Lengths []uint64
}
type Event struct {
	Operation        Op
	Label            uint64
	Kind, Flags      uint16
	Outcome          int32
	Value, Reference uint64
}
type Claim struct {
	Operation         Op
	Port, Session     Ref
	SessionGen, Claim uint64
	Ordinal, Stage    uint32
	Event             Event
}
type Interest struct {
	Operation                  Op
	Ordinal                    uint32
	FD                         int32
	SlotGen                    uint64
	Opened                     Ref
	Events, Ready              uint32
	SourceGen, UserData, Order uint64
	Flags, Reserved            uint32
}
type Pipe struct {
	ReadEnds, WriteEnds, Capacity, Head, Tail uint64
	Contents                                  Ref
}
type Index struct {
	Service, State Ref
	Generation     uint64
	Role, Reserved uint32
}

func (t Thread) valid() bool {
	c, x := t.Context, t.Extension
	if !t.Image.Valid() || t.ImageGen == 0 || !t.Space.Valid() || t.Point == 0 || t.Reason < 1 || t.Reason > 3 || t.Reserved != 0 || c.Reserved != ([4]uint64{}) || c.ExtBytes != uint64(len(x)) || c.PC == 0 || c.SP == 0 {
		return false
	}
	if c.ExtKind == 0 && len(x) != 0 || c.Machine != 62 && c.TLS1 != 0 {
		return false
	}
	switch c.Machine {
	case 62:
		if c.UserFlags&^0xcd5 != 0 {
			return false
		}
		for _, v := range c.Reg[15:] {
			if v != 0 {
				return false
			}
		}
		return c.ExtKind == 0 || c.ExtKind == 1 && len(x) >= 576 && len(x)%8 == 0 && le.Uint64(x[520:]) == 0
	case 183:
		return c.PC%4 == 0 && c.UserFlags&^0xf0000000 == 0 && c.Reg[31] == 0 && (c.ExtKind == 0 || c.ExtKind == 2 && len(x) == 520)
	case 243:
		return c.PC%2 == 0 && c.UserFlags == 0 && c.Reg[0] == 0 && c.Reg[2] == c.SP && c.Reg[4] == c.TLS0 && (c.ExtKind == 0 || c.ExtKind == 3 && len(x) == 264 && le.Uint32(x[260:]) == 0)
	case 258:
		return c.PC%4 == 0 && c.UserFlags == 0 && c.Reg[0] == 0 && c.Reg[3] == c.SP && c.Reg[2] == c.TLS0 && (c.ExtKind == 0 || c.ExtKind == 4 && len(x) == 272 && le.Uint64(x[256:]) <= 255 && le.Uint32(x[268:]) == 0)
	}
	return false
}
func (w Wait) valid() bool {
	if !w.Thread.ID.Valid() || !w.Operation.Valid() || w.RouteGen == 0 || !w.Port.ID.Valid() || !w.Area.ID.Valid() || w.AreaSize < 96 || !validRange(w.AreaOffset, uint64(w.AreaSize)) || w.Stage < 1 || w.Stage > 6 || w.TimeMode > 3 || w.TimeMode == 2 && !w.Clock.ID.Valid() || w.TimeMode != 2 && w.Clock != (Ref{}) {
		return false
	}
	b := w.Detail
	switch w.Protocol {
	case 1:
		var k Key
		if len(b) != 48 || w.Method != 1 {
			return false
		}
		_, e := binary.Decode(b, le, &k)
		return e == nil && k.Valid()
	case 2:
		switch w.Method {
		case 1:
			if len(b)%8 != 0 {
				return false
			}
			for i := 0; i < len(b); i += 8 {
				if le.Uint16(b[i+6:]) != 0 {
					return false
				}
			}
			return true
		case 2:
			if len(b) < 8 || (len(b)-8)%3 != 0 || le.Uint64(b) > 7 {
				return false
			}
			width := (len(b) - 8) / 3
			for i := 0; i < 3; i++ {
				if b[0]&(1<<i) == 0 {
					for _, x := range b[8+i*width : 8+(i+1)*width] {
						if x != 0 {
							return false
						}
					}
				}
			}
			return true
		case 3:
			return len(b) == 0
		}
	case 3, 4:
		if w.Method < 1 || w.Method > 2 || len(b) < 16 || le.Uint32(b[4:]) > 1024 || uint64(le.Uint32(b[8:])) != uint64(len(b)-16) {
			return false
		}
		if w.Protocol == 3 {
			return le.Uint32(b) == 0 && le.Uint64(b[8:]) == 0
		}
		return w.Method == 1 && le.Uint32(b[8:]) == 0 || w.Method == 2 && le.Uint32(b[12:]) == 0
	}
	return false
}
func (e Event) valid() bool {
	if !e.Operation.Valid() || e.Reference != 0 || e.Kind < 1 || e.Kind > 4 || e.Flags > 3 {
		return false
	}
	switch e.Outcome {
	case 0:
		return e.Kind != 3 || e.Value == 1
	case -13, -14, -15, -20, -21:
	default:
		if e.Outcome < 0 || e.Kind > 2 {
			return false
		}
	}
	return e.Kind == 1 || e.Value == 0
}

var protocolName = regexp.MustCompile(`^([a-z][a-z0-9_]*\.)+[A-Z][A-Za-z0-9]*@[0-9]+\.[0-9]+\.[0-9]+$`)

func validEntry(kind uint16, value any) bool {
	switch e := value.(type) {
	case Manifest:
		return kind == 1 && e.Kind >= 2 && e.Kind <= 14 && e.Kind != ThreadKind && e.Reserved == 0 && e.Parts > 0 && e.Generation != 0 && e.Owner.ID.Valid()
	case Execution:
		return kind == 2 && e.Image.Valid() && e.ImageGen != 0 && e.Space.Valid() && e.Group.ID.Valid() && e.Handles.ID.Valid() && (e.UnixTask == (Ref{}) || e.UnixTask.ID.Valid()) && e.ClientEpoch != 0 && e.NextSerial != 0 && e.Flags <= 3
	case Directory:
		return kind == 3 && e.Thread.ID.Valid() && e.RunGen != 0 && e.Location.Valid() && e.Reserved == 0 && e.State >= 1 && e.State <= 3 && (e.State == 3 && e.Wait.ID.Valid() || e.State != 3 && e.Wait == (Ref{}))
	case Thread:
		return kind == 4 && e.valid()
	case Mapping:
		return kind == 5 && validRange(e.Start, e.Length) && validRange(e.Offset, e.Length) && e.Backing.ID.Valid() && e.Ceiling <= 7 && e.Current&^e.Ceiling == 0 && e.Layout != 0 && e.Policy >= 1 && e.Policy <= 5 && e.Reserved == 0
	case Data:
		return kind == 6 && validRange(e.Offset, uint64(len(e.Bytes)))
	case Handle:
		if kind != 7 || e.Handle == 0 || !e.Object.ID.Valid() || !e.Branch.Valid() || e.BranchGen == 0 || e.OwnerGen == 0 || len(e.Protocol) > 65535 || !protocolName.MatchString(e.Protocol) || len(e.Methods) == 0 || len(e.Methods) > 1024 {
			return false
		}
		var prev uint32
		for _, m := range e.Methods {
			if m <= prev {
				return false
			}
			prev = m
		}
		return true
	case Descriptor:
		return kind == 8 && e.FD >= 0 && e.Flags <= 1 && e.SlotGen != 0 && e.Opened.ID.Valid() && e.Grant.Valid()
	case Wait:
		return kind == 9 && e.valid()
	case Progress:
		if kind != 10 || !e.Operation.Valid() || !e.Opened.ID.Valid() || !e.Data.ID.Valid() || e.Requested > ^uint64(0)-e.Position || e.Effect > e.Requested || e.Delivered > e.Effect || e.Flags > 31 || e.Reserved != 0 || len(e.Lengths) > 1024 {
			return false
		}
		left := e.Requested
		for _, n := range e.Lengths {
			if n > left {
				return false
			}
			left -= n
		}
		return left == 0
	case Claim:
		return kind == 11 && e.Operation.Valid() && e.Port.ID.Valid() && e.Session.ID.Valid() && e.SessionGen != 0 && e.Claim != 0 && e.Stage >= 1 && e.Stage <= 3 && e.Event.Operation == e.Operation && e.Event.valid()
	case Interest:
		return kind == 12 && (e.Operation.Valid() || e.Operation == (Op{})) && e.FD >= 0 && e.SlotGen != 0 && e.Opened.ID.Valid() && e.SourceGen != 0 && e.Flags <= 31 && e.Reserved == 0 && (e.Order != 0) == (e.Flags&8 != 0)
	case Pipe:
		return kind == 13 && e.Capacity != 0 && e.Contents.ID.Valid()
	case Index:
		return kind == 14 && e.Service.ID.Valid() && e.State.ID.Valid() && e.Generation != 0 && e.Role >= 1 && e.Role <= 8 && e.Reserved == 0
	}
	return false
}
