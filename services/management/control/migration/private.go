package migration

import (
	"context"
	"crypto/sha256"
	"sync/atomic"
	"time"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// One GMG1 backing fragment, including its header, fits in one registered
// RXE staging window. The peer gets no write access to an execution frame.
const fragmentBytes = 44 * 4096
const fragmentHeader = HeaderSize + 12

type privateCopy struct {
	bound   atomic.Bool
	next    atomic.Uint32
	receipt atomic.Pointer[ID]
}

func (x *moveObject) parts() uint32 {
	return uint32((x.region.Length + fragmentBytes - 1) / fragmentBytes)
}

func (x *moveObject) fragment(part uint32, mode uint16) portal.Transfer {
	start := uint64(part) * fragmentBytes
	n := min(x.region.Length-start, uint64(fragmentBytes))
	key := le.AppendUint64(nil, x.region.Backing.ID.Issuer)
	key = le.AppendUint64(key, x.region.Backing.ID.Serial)
	key = le.AppendUint64(key, x.region.Backing.Sub)
	key = le.AppendUint32(key, part)
	return portal.Transfer{Purpose: 4, Mode: mode, Bytes: n + fragmentHeader, Context: portal.ID(planID(key))}
}

func (c *privateCopy) permits(x *moveObject, t portal.Transfer, mode uint16) bool {
	if !c.bound.Load() || c.receipt.Load() != nil || x.region.Policy != 2 {
		return false
	}
	i := c.next.Load()
	return i < x.parts() && t == x.fragment(i, mode)
}

func (x *moveObject) encodePart(part uint32, b []byte) ([]byte, error) {
	return (Record{
		Kind: DataKind, Owner: x.region.Backing, Generation: 1, Part: part,
		Parts: x.parts(), Cut: 1, Entries: []any{Data{x.region.Offset + uint64(part)*fragmentBytes, b}},
	}).MarshalBinary()
}

func (x *moveObject) decodePart(part uint32, b []byte) ([]byte, error) {
	r, err := ParseRecord(b)
	if err != nil || r.Kind != DataKind || r.Owner != x.region.Backing || r.Generation != 1 ||
		r.Part != part || r.Parts != x.parts() || part >= r.Parts || r.Cut != 1 || len(r.Entries) != 1 {
		return nil, ErrInvalid
	}
	data, ok := r.Entries[0].(Data)
	if !ok || data.Offset != x.region.Offset+uint64(part)*fragmentBytes ||
		uint64(len(data.Bytes))+fragmentHeader != x.fragment(part, 1).Bytes {
		return nil, ErrInvalid
	}
	return data.Bytes, nil
}

// A single fragment is in flight at a time. Only an exact completed
// reservation allows another registration. A missing receipt never causes
// a second DMA or a fallback to a different transport.
func confirmPart(ctx context.Context, a *portal.Association, f portal.Frame, token portal.Token, size uint64) error {
	return retryPaced(ctx, a.Done(), nil, 250*time.Microsecond, func() error {
		phase, n, err := a.Status(ctx, f, portal.BusinessLane, token)
		if err != nil {
			return err
		}
		if phase == 2 || phase == 3 {
			return control.ErrAgain
		}
		if phase != 4 || n != size {
			return control.ErrDenied
		}
		return nil
	})
}

// copyRegion runs only after the signed local provider has admitted a
// stopped, single-threaded image. The 61 receipt binds the complete ordered
// GMG1 stream. The source must verify it before 51 and the run decision.
func (s *moveSession) copyRegion(ctx context.Context, x *moveObject) (ID, error) {
	a := s.link()
	c := s.cfg
	if !s.live(a) || !x.copy.bound.Load() || x.region.Policy != 2 || x.copy.receipt.Load() != nil {
		return ID{}, control.ErrDenied
	}
	h := sha256.New()
	f := portal.Frame{Kind: portal.Control, Internal: true, Op: portal.Op(x.op), Method: 60, Remaining: portal.Unlimited}
	var buf []byte
	var previous portal.Token
	var previousBytes uint64
	if c.Local == 1 {
		buf = make([]byte, min(uint64(fragmentBytes), x.region.Length))
		defer clear(buf)
	}
	for i := uint32(0); i < x.parts(); i++ {
		if !s.live(a) || a != s.link() || !c.Admit() {
			return ID{}, control.ErrDenied
		}
		t := x.fragment(i, c.PrivateMode)
		va := x.region.Start + uint64(i)*fragmentBytes
		if c.Local == 1 {
			page := buf[:t.Bytes-fragmentHeader]
			if err := c.Platform.ReadPage(c.PID, va, page); err != nil {
				return ID{}, err
			}
			raw, err := x.encodePart(i, page)
			if err != nil {
				return ID{}, err
			}
			h.Write(raw)
			// Build the next immutable record while the receiver is writing
			// the last one. No new BEGIN or DMA is issued until phase 4.
			if i != 0 {
				if err = confirmPart(ctx, a, f, previous, previousBytes); err != nil {
					clear(raw)
					return ID{}, err
				}
				if !s.live(a) || a != s.link() || !c.Admit() {
					clear(raw)
					return ID{}, control.ErrDenied
				}
			}
			if i+1 == x.parts() {
				// The receiver can report as soon as the final SEAL is consumed.
				id := planID(h.Sum(nil))
				x.copy.receipt.Store(&id)
			}
			if t.Mode == 1 {
				previous, err = a.Copy(ctx, f, t, raw)
			} else {
				previous, err = a.Direct(ctx, f, t, raw)
			}
			clear(raw)
			if err != nil {
				return ID{}, err
			}
			previousBytes = t.Bytes
			if s.counts != nil {
				s.counts.transferred.Add(t.Bytes)
			}
		} else {
			token, raw, err := a.WaitSealed(ctx, f, t)
			if err != nil {
				return ID{}, err
			}
			page, err := x.decodePart(i, raw)
			if err == nil {
				h.Write(raw)
				err = c.Platform.WritePage(c.PID, va, page)
				clear(page)
			}
			if err != nil {
				a.Finish(token)
				return ID{}, err
			}
			x.copy.next.Store(i + 1)
			if err := a.Finish(token); err != nil {
				return ID{}, err
			}
		}
	}
	if c.Local == 1 {
		if err := confirmPart(ctx, a, f, previous, previousBytes); err != nil {
			return ID{}, err
		}
	}
	digest := h.Sum(nil)
	id := planID(digest)
	x.copy.receipt.Store(&id)
	c.Log("GLENDA:MOVE private node=%d sub=%d op=%d:%d mode=%d parts=%d bytes=%d sha256=%x",
		c.Local, x.root.Sub, x.op.Epoch, x.op.Serial, c.PrivateMode, x.parts(), x.region.Length, digest)
	return id, nil
}
