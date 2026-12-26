// Package wait supplies the optional local glenda.wait registration adapter
// used by unix-wait, communication, network and event. It owns no listener,
// native handles or scheduler. B2 selectors terminate at the local binding.
package wait

import (
	"bytes"
	"encoding/binary"
	"glenda/services/management/control/migration"
	"math"
)

type Ref = migration.Ref
type Op = migration.Op
type Peer = migration.Peer

type Protocol uint16

const (
	Word Protocol = iota + 1
	Ready
	Pipe
	Socket
)

type WaitError uint32

const (
	Invalid WaitError = iota + 1
	Denied
	Stale
	Unsupported
	Exhausted
	Closed
	Full
	Conflict
)

func (e WaitError) Error() string {
	if e < Invalid || e > Conflict {
		return "invalid wait error"
	}
	return [...]string{"", "invalid", "denied", "stale", "unsupported", "exhausted", "closed", "full", "conflict"}[e]
}

const (
	Private   uint32 = 1
	Compare   uint32 = 2
	Dedicated uint32 = 4
)
const (
	EOF              uint32 = 1
	Truncated        uint32 = 2
	AddressTruncated uint32 = 4
)

var le = binary.LittleEndian

type Command struct {
	Protocol                     Protocol
	Method                       uint16
	Target                       uint64
	Operation                    Op
	Port, Memory, Offset         uint64
	Size                         uint32
	Options, TimeMode            uint32
	Time, Domain                 uint64
	Data, DataOffset, DataLength uint64
	Output                       uint32
	Address, Address2            uint64
	Argument, Move, Expected     uint32
	FD                           int32
	Count                        uint64
	Flags, Capacity              uint32
	Vectors                      []uint64
	Destination, Input, Payload  []byte
}

func fits(off, size uint64) bool      { return off <= math.MaxUint64-size }
func overlaps(x, n, y, m uint64) bool { return n != 0 && m != 0 && x < y+m && y < x+n }

// Decode expects the already bounded, locally authorized range, not an
// entire mapping. No application pointer survives normalization by a service.
func Decode(protocol Protocol, method uint16, b, area []byte) (Command, error) {
	var c Command
	n := 64
	if protocol == Ready {
		n = 56
		if method == 3 {
			n = 60
		}
	}
	if len(b) != n || len(area) < 96 || method == 0 || method > 3 || protocol < Word || protocol > Socket || protocol >= Pipe && method > 2 {
		return c, Invalid
	}
	c = Command{Protocol: protocol, Method: method, Target: le.Uint64(b), Operation: Op{Epoch: le.Uint64(b[8:]), Serial: le.Uint64(b[16:])}, Port: le.Uint64(b[24:]), Memory: le.Uint64(b[32:]), Offset: le.Uint64(b[40:]), Size: le.Uint32(b[48:]), Options: le.Uint32(area), TimeMode: le.Uint32(area[4:]), Time: le.Uint64(area[8:]), Domain: le.Uint64(area[16:]), Output: le.Uint32(area[28:]), Data: le.Uint64(area[32:]), DataOffset: le.Uint64(area[40:]), DataLength: le.Uint64(area[48:])}
	input := uint64(le.Uint32(area[24:]))
	if c.Target == 0 || !c.Operation.Valid() || c.Port == 0 || c.Memory == 0 || uint64(len(area)) != uint64(c.Size) || 96+input+uint64(c.Output) != uint64(c.Size) || !fits(c.Offset, uint64(c.Size)) || le.Uint64(area[56:]) != 0 || c.TimeMode > 2 || (c.Domain != 0) != (c.TimeMode == 2) || c.TimeMode == 0 && c.Time != 0 {
		return Command{}, Invalid
	}
	if c.Options&Dedicated == 0 && (c.Data|c.DataOffset|c.DataLength) != 0 {
		return Command{}, Invalid
	}
	v := bytes.Clone(area[96 : 96+input])
	c.Input = v
	switch protocol {
	case Word:
		c.Address = le.Uint64(b[52:])
		c.Argument = le.Uint32(b[60:])
		if c.Options & ^(Private|Compare) != 0 || c.Address%4 != 0 || c.Output != 0 || method != 3 && (input != 0 || c.Options&Compare != 0) {
			return Command{}, Invalid
		}
		if method == 3 {
			if input != 16 {
				return Command{}, Invalid
			}
			c.Address2 = le.Uint64(v)
			c.Move = le.Uint32(v[8:])
			c.Expected = le.Uint32(v[12:])
			if c.Address2%4 != 0 || c.Address2 == c.Address || c.Options&Compare == 0 && c.Expected != 0 {
				return Command{}, Invalid
			}
		}
	case Ready:
		if c.Options != 0 {
			return Command{}, Invalid
		}
		c.Argument = le.Uint32(b[52:])
		count := uint64(c.Argument)
		switch method {
		case 1:
			if input != count*8 || uint64(c.Output) != count*2 {
				return Command{}, Invalid
			}
			for i := 6; i < len(v); i += 8 {
				if le.Uint16(v[i:]) != 0 {
					return Command{}, Invalid
				}
			}
		case 2:
			width := (count + 7) / 8
			if input != 8+3*width || uint64(c.Output) != 3*width || le.Uint64(v) > 7 {
				return Command{}, Invalid
			}
			for k := range 3 {
				set := v[8+uint64(k)*width : 8+uint64(k+1)*width]
				for i, x := range set {
					if x != 0 && (v[0]&(1<<k) == 0 || i == len(set)-1 && count%8 != 0 && x>>(count%8) != 0) {
						return Command{}, Invalid
					}
				}
			}
		case 3:
			c.FD = int32(c.Argument)
			c.Argument = le.Uint32(b[56:])
			if input != 0 || c.Argument == 0 || uint64(c.Output) != 12*uint64(c.Argument) {
				return Command{}, Invalid
			}
		}
	case Pipe, Socket:
		if c.Options & ^Dedicated != 0 || len(v) < 16 {
			return Command{}, Invalid
		}
		c.FD = int32(le.Uint32(b[52:]))
		c.Count = le.Uint64(b[56:])
		c.Flags = le.Uint32(v)
		vectors := uint64(le.Uint32(v[4:]))
		address := uint64(le.Uint32(v[8:]))
		c.Capacity = le.Uint32(v[12:])
		base := 16 + 8*vectors + address
		if vectors > 1024 || base > input || protocol == Pipe && (c.Flags != 0 || address != 0 || c.Capacity != 0) || method == 1 && address != 0 || method == 2 && c.Capacity != 0 {
			return Command{}, Invalid
		}
		left := c.Count
		for i := uint64(0); i < vectors; i++ {
			length := le.Uint64(v[16+8*i:])
			if length > left {
				return Command{}, Invalid
			}
			left -= length
			c.Vectors = append(c.Vectors, length)
		}
		if left != 0 {
			return Command{}, Invalid
		}
		c.Destination = v[base-address : base]
		c.Input = v[:base:base]
		out := uint64(0)
		if c.Capacity != 0 {
			out = 8 + uint64(c.Capacity)
		}
		if c.Options&Dedicated != 0 {
			if c.Data == 0 || c.DataLength != c.Count || !fits(c.DataOffset, c.Count) || c.Data == c.Memory && overlaps(c.Offset, uint64(c.Size), c.DataOffset, c.Count) {
				return Command{}, Invalid
			}
		} else if method == 1 {
			if !fits(out, c.Count) {
				return Command{}, Invalid
			}
			out += c.Count
		} else {
			if c.Count != input-base {
				return Command{}, Invalid
			}
			c.Payload = v[base:]
			base = input
		}
		if input != base || out > uint64(c.Output) || method == 2 && c.Output != 0 {
			return Command{}, Invalid
		}
	}
	return c, nil
}

type Result struct {
	Value        int64
	Errno, Flags uint32
	Progress     uint64
	Output, Data []byte
}

func failure(errno uint32) Result { return Result{Value: -1, Errno: errno} }
func (r Result) write(c Command, area, data []byte) error {
	if r.Flags > 7 || r.Errno != 0 && r.Value != -1 || r.Errno == 0 && r.Value < 0 || uint64(len(r.Output)) > uint64(c.Output) || r.Progress > c.Count || len(r.Data) > len(data) || uint64(len(area)) != uint64(c.Size) {
		return Invalid
	}
	copy(data, r.Data)
	copy(area[len(area)-int(c.Output):], r.Output)
	le.PutUint64(area[64:], uint64(r.Value))
	le.PutUint32(area[72:], r.Errno)
	le.PutUint32(area[76:], r.Flags)
	le.PutUint64(area[80:], r.Progress)
	le.PutUint32(area[88:], uint32(len(r.Output)))
	clear(area[92:96])
	return nil
}
