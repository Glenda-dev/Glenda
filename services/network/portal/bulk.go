package portal

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"errors"
	"fmt"
	"sync"
	"time"
)

const (
	Begin uint32 = iota + 1
	Chunk
	Seal
	Release
	Status
)
const (
	MaxChunk  = MaxFrame - HeaderSize - 24
	MaxRecord = 64 << 20
)

type Transfer struct {
	Purpose, Mode uint16
	Index         uint32
	Bytes         uint64
	Context       ID
}

func (t Transfer) valid(f Frame, lane uint8) bool {
	if t.Purpose < 1 || t.Purpose > 5 || t.Mode < 1 || t.Mode > 4 || !t.Context.Valid() || t.Bytes == 0 {
		return false
	}
	if t.Purpose <= 3 {
		return f.SID != 0 && t.Index < 64 && t.Bytes <= 0xffffffff && lane == BusinessLane
	}
	if t.Index != 0 || t.Bytes > MaxRecord || f.SID != 0 || !f.Internal {
		return false
	}
	if t.Purpose == 5 {
		return lane == ControlLane && t.Context == (ID{f.Op.Epoch, f.Op.Serial})
	}
	return lane == BusinessLane
}
func (t Transfer) encode() []byte {
	b := make([]byte, 32)
	le.PutUint16(b, t.Purpose)
	le.PutUint16(b[2:], t.Mode)
	le.PutUint32(b[4:], t.Index)
	le.PutUint64(b[8:], t.Bytes)
	putID(b[16:], t.Context)
	return b
}
func putToken(b []byte, t Token) { le.PutUint64(b, t.Slot); le.PutUint64(b[8:], t.Generation) }
func getToken(b []byte) Token    { return Token{le.Uint64(b), le.Uint64(b[8:])} }

// transferName identifies a single attachment of an operation. Mode, byte
// length, internal flag, source window and expected digest are checked against
// the original reservation. A mismatch is a conflict, never a new allocation.
type transferName struct {
	sid     uint64
	op      Op
	context ID
	index   uint32
	purpose uint16
}

type reservation struct {
	token    Token
	request  Transfer
	expected [32]byte
	sid      uint64
	op       Op
	internal bool
	phase    uint32
	next     uint64
	data     []byte
	source   Window
	target   Registration
}
type receiver struct {
	mu               sync.Mutex
	changed          chan struct{}
	base, used, high uint64
	free             []uint64
	records          []*reservation
	unused           []reservation
	byName           map[transferName]*reservation
}

// notify runs under mu. No per-receipt channel is retained in the history.
// All waiters recheck the exact reservation under that same lock.
func (r *receiver) notify() {
	if r.changed != nil {
		close(r.changed)
		r.changed = nil
	}
}

// Generations index a bounded, append-only receipt history. A retired slot
// can be reused immediately, but the old generation can only see its own
// terminal status. The random base is local to this direction and association.
func (r *receiver) lookup(t Token) *reservation {
	i := t.Generation - r.base
	if !t.Valid() || i >= uint64(len(r.records)) || r.records[i].token != t {
		return nil
	}
	return r.records[i]
}

func (s *reservation) name() transferName {
	return transferName{s.sid, s.op, s.request.Context, s.request.Index, s.request.Purpose}
}

// A handful of receipts is typical of a short association. Only pay for
// an index once there are enough keys for a scan to become expensive.
const shortHistory = 8

func (r *receiver) find(f *Frame, t *Transfer) *reservation {
	if r.byName != nil {
		return r.byName[transferName{f.SID, f.Op, t.Context, t.Index, t.Purpose}]
	}
	for _, s := range r.records {
		if s.sid == f.SID && s.op == f.Op && s.request.Purpose == t.Purpose &&
			s.request.Index == t.Index && s.request.Context == t.Context {
			return s
		}
	}
	return nil
}

func (r *receiver) add(entry reservation, limit int) Token {
	n := len(r.records)
	if n == 0 {
		var nonce [8]byte
		for r.base == 0 || r.base > ^uint64(0)-uint64(limit) {
			rand.Read(nonce[:])
			r.base = le.Uint64(nonce[:])
		}
	}
	if n == shortHistory {
		r.byName = make(map[transferName]*reservation, 2*shortHistory)
		for _, prior := range r.records {
			r.byName[prior.name()] = prior
		}
	}
	// Allocate stable records in small batches. Growing the pointer index
	// neither copies past records nor invalidates entries in byName.
	if len(r.unused) == 0 {
		r.unused = make([]reservation, min(limit-n, 64, max(2, n)))
	}
	s := &r.unused[0]
	r.unused = r.unused[1:]
	*s = entry
	if n := len(r.free); n > 0 {
		s.token.Slot = r.free[n-1]
		r.free = r.free[:n-1]
	} else {
		r.high++
		s.token.Slot = r.high
	}
	s.token.Generation = r.base + uint64(len(r.records))
	r.records = append(r.records, s)
	if r.byName != nil {
		r.byName[s.name()] = s
	}
	r.used += s.request.Bytes
	return s.token
}

func (a *Association) bulk(lane uint8, f Frame) ([]byte, int32) {
	r := &a.inbound
	b := f.Body
	if f.Method == Begin {
		if len(b) < 32 {
			return nil, -7
		}
		req := Transfer{le.Uint16(b), le.Uint16(b[2:]), le.Uint32(b[4:]), le.Uint64(b[8:]), getID(b[16:])}
		if !req.valid(f, lane) {
			return nil, -7
		}
		var source Window
		d := a.staging(lane)
		if req.Mode == 4 || req.Mode != 1 && d == nil {
			return nil, -17
		}
		if req.Mode == 3 {
			var err error
			source, err = ParseWindow(b[32:])
			if err != nil || source.Bytes != req.Bytes {
				return nil, -7
			}
		} else if len(b) != 32 {
			return nil, -7
		}
		if a.cfg.Authorize == nil || !a.cfg.Authorize(a.Peer(), f, req) {
			return nil, -5
		}
		var expected [32]byte
		if check := a.cfg.SealDigest; check != nil {
			expected = check(a.Peer(), f, req)
		}
		r.mu.Lock()
		defer r.mu.Unlock()
		reply := make([]byte, 16)
		if s := r.find(&f, &req); s != nil {
			if req != s.request || s.internal != f.Internal || source != s.source || expected != s.expected {
				return nil, Conflict
			}
			if s.phase == 5 {
				return nil, -21
			}
			if s.phase == 4 {
				return nil, -6
			}
			if req.Mode == 2 {
				if s.phase != 1 || s.target == nil {
					return nil, -6
				}
				w := s.target.Window()
				b, err := w.MarshalBinary()
				if err != nil || w.Bytes != req.Bytes {
					s.phase = 5
					r.notify()
					return nil, -21
				}
				reply = append(reply, b...)
			}
			putToken(reply, s.token)
			return reply, 0
		}
		return a.allocate(&f, req, source, expected, d, reply)
	}
	if len(b) < 16 {
		return nil, -7
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	s := r.lookup(getToken(b))
	if s == nil {
		return nil, -6
	}
	if s.sid != f.SID || s.op != f.Op || s.internal != f.Internal || !s.request.valid(f, lane) {
		return nil, -5
	}
	switch f.Method {
	case Chunk:
		if s.request.Mode != 1 || len(b) <= 24 || len(b) > MaxChunk+24 {
			return nil, -7
		}
		if s.phase != 1 || le.Uint64(b[16:]) != s.next {
			return nil, Conflict
		}
		if uint64(len(b)-24) > s.request.Bytes-s.next {
			return nil, -8
		}
		s.next += uint64(copy(s.data[s.next:], b[24:]))
		return le.AppendUint64(nil, s.next), 0
	case Seal:
		if len(b) != 24 || le.Uint64(b[16:]) != s.request.Bytes {
			return nil, -7
		}
		if s.phase == 5 {
			return nil, -21
		}
		if s.phase == 1 && s.request.Mode != 1 {
			var err error
			if s.request.Mode == 2 {
				s.data, err = s.target.Revoke()
				if err == nil {
					s.target = nil
				}
			} else {
				err = a.staging(lane).Read(s.source, s.data)
			}
			if err != nil || uint64(len(s.data)) != s.request.Bytes {
				s.phase = 5
				r.notify()
				return nil, -21
			}
			s.next = s.request.Bytes
		}
		if s.next != s.request.Bytes {
			return nil, -11
		}
		if s.phase == 1 {
			if s.expected != ([32]byte{}) && sha256.Sum256(s.data) != s.expected {
				r.drop(s)
				return nil, -5
			}
			s.phase = 2
			r.notify()
		}
		if s.phase != 2 {
			return nil, -6
		}
		return nil, 0
	case Release:
		if len(b) != 16 {
			return nil, -7
		}
		if s.phase == 3 {
			return nil, -10
		}
		if s.phase == 5 {
			return nil, -21
		}
		if s.phase != 4 {
			if s.target != nil {
				if _, err := s.target.Revoke(); err != nil {
					s.phase = 5
					r.notify()
					return nil, -21
				}
				s.target = nil
			}
			r.drop(s)
		}
		return nil, 0
	case Status:
		if len(b) != 16 {
			return nil, -7
		}
		out := make([]byte, 16)
		le.PutUint32(out, s.phase)
		le.PutUint64(out[8:], s.next)
		return out, 0
	}
	return nil, -2
}

// allocate runs with the receiver locked after an authorized BEGIN miss.
func (a *Association) allocate(f *Frame, req Transfer, source Window, expected [32]byte, d Staging, reply []byte) ([]byte, int32) {
	r := &a.inbound
	// Keep terminal tombstones until association shutdown. Never issue a
	// second staging area because a RELEASE reply was lost.
	if len(r.records) >= a.cfg.MaxTransfers || req.Bytes > a.cfg.MaxStaging-r.used || req.Bytes > uint64(^uint(0)>>1) {
		return nil, -9
	}
	s := reservation{request: req, expected: expected, sid: f.SID, op: f.Op, internal: f.Internal, phase: 1, source: source}
	if req.Mode == 2 {
		target, e := d.ExposeWrite(int(req.Bytes))
		if e != nil {
			return nil, statusOf(e)
		}
		s.target = target
		w := target.Window()
		window, err := w.MarshalBinary()
		if err != nil || w.Bytes != req.Bytes {
			// Failed revocation leaves the device holding a live grant.
			// Charge and quarantine it even though BEGIN returned no token.
			if _, revokeErr := target.Revoke(); revokeErr != nil {
				s.phase = 5
				r.add(s, a.cfg.MaxTransfers)
				r.notify()
			}
			return nil, -21
		}
		reply = append(reply, window...)
	} else {
		s.data = make([]byte, req.Bytes)
	}
	putToken(reply, r.add(s, a.cfg.MaxTransfers))
	return reply, 0
}

func (r *receiver) drop(s *reservation) {
	clear(s.data)
	s.data = nil
	r.free = append(r.free, s.token.Slot)
	r.used -= s.request.Bytes
	s.phase = 4
	r.notify()
}

// Take transfers a sealed buffer to exactly one authorized local owner.
// No bytes are exposed while a copy is incomplete. Call Finish after use.
func (a *Association) Take(t Token, parent Frame, req Transfer) ([]byte, error) {
	if a.ctx.Err() != nil {
		return nil, ErrClosed
	}
	r := &a.inbound
	r.mu.Lock()
	defer r.mu.Unlock()
	s := r.lookup(t)
	if s == nil || s.request != req || s.op != parent.Op || s.sid != parent.SID || s.internal != parent.Internal || s.phase != 2 {
		return nil, ErrDenied
	}
	s.phase = 3
	return s.data, nil
}
func (a *Association) Finish(t Token) error {
	r := &a.inbound
	r.mu.Lock()
	defer r.mu.Unlock()
	s := r.lookup(t)
	if s == nil || s.phase != 3 {
		return ErrDenied
	}
	r.drop(s)
	return nil
}

type RemoteError int32

func (e RemoteError) Error() string { return fmt.Sprintf("portal: status %d", e) }
func (a *Association) transfer(ctx context.Context, lane uint8, parent Frame, method uint32, b []byte, start time.Time) ([]byte, error) {
	f := Frame{Kind: Bulk, Internal: parent.Internal, SID: parent.SID, Op: parent.Op, Method: method, Remaining: parent.Remaining, Body: b}
	if f.Remaining != Unlimited && f.Remaining != 0 {
		spent := uint64(time.Since(start))
		if spent >= f.Remaining {
			return nil, context.DeadlineExceeded
		}
		f.Remaining -= spent
	}
	reply, e := a.Call(ctx, lane, f)
	if e != nil {
		return nil, e
	}
	if reply.Status != 0 {
		return nil, RemoteError(reply.Status)
	}
	return reply.Body, nil
}

// Copy sends exactly one approved range. A partial attempt returns its
// original token when known. Never retry the parent invocation on failure.
func (a *Association) Copy(ctx context.Context, parent Frame, t Transfer, data []byte) (Token, error) {
	start := time.Now()
	lane := BusinessLane
	if t.Purpose == 5 {
		lane = ControlLane
	}
	if t.Mode != 1 || !t.valid(parent, lane) || t.Bytes != uint64(len(data)) {
		return Token{}, ErrProtocol
	}
	b, err := a.transfer(ctx, lane, parent, Begin, t.encode(), start)
	if err != nil {
		return Token{}, err
	}
	if len(b) != 16 || !getToken(b).Valid() {
		return Token{}, ErrProtocol
	}
	token := getToken(b)
	for off := 0; off < len(data); {
		n := min(MaxChunk, len(data)-off)
		chunk := make([]byte, 24+n)
		putToken(chunk, token)
		le.PutUint64(chunk[16:], uint64(off))
		copy(chunk[24:], data[off:off+n])
		next, e := a.transfer(ctx, lane, parent, Chunk, chunk, start)
		if e != nil {
			return token, e
		}
		off += n
		if len(next) != 8 || le.Uint64(next) != uint64(off) {
			return token, ErrProtocol
		}
	}
	result, e := a.transfer(ctx, lane, parent, Seal, le.AppendUint64(b, t.Bytes), start)
	if e == nil && len(result) != 0 {
		e = ErrProtocol
	}
	return token, e
}
func (a *Association) Release(ctx context.Context, parent Frame, lane uint8, t Token) error {
	b := make([]byte, 16)
	putToken(b, t)
	out, e := a.transfer(ctx, lane, parent, Release, b, time.Now())
	if e == nil && len(out) != 0 {
		return ErrProtocol
	}
	return e
}
func (a *Association) Status(ctx context.Context, parent Frame, lane uint8, t Token) (uint32, uint64, error) {
	b := make([]byte, 16)
	putToken(b, t)
	out, e := a.transfer(ctx, lane, parent, Status, b, time.Now())
	if e != nil {
		return 0, 0, e
	}
	if len(out) != 16 || le.Uint32(out[4:]) != 0 || le.Uint32(out) < 1 || le.Uint32(out) > 5 {
		return 0, 0, ErrProtocol
	}
	return le.Uint32(out), le.Uint64(out[8:]), nil
}
func statusOf(e error) int32 {
	var remote RemoteError
	switch {
	case errors.As(e, &remote):
		return int32(remote)
	case errors.Is(e, ErrUnknown):
		return -20
	case errors.Is(e, ErrCredit):
		return -11
	case errors.Is(e, ErrProtocol):
		return -7
	case errors.Is(e, ErrDenied):
		return -5
	case errors.Is(e, context.DeadlineExceeded):
		return -12
	default:
		return -20
	}
}

// TakeSealed resolves the single transfer authorized by an asynchronous
// completion. The Event itself contains no transport-local token.
func (a *Association) TakeSealed(parent Frame, req Transfer) (Token, []byte, error) {
	r := &a.inbound
	r.mu.Lock()
	defer r.mu.Unlock()
	if a.ctx.Err() != nil {
		return Token{}, nil, ErrClosed
	}
	if s := r.find(&parent, &req); s != nil && s.request == req && s.internal == parent.Internal && s.phase == 2 {
		s.phase = 3
		return s.token, s.data, nil
	}
	return Token{}, nil, ErrDenied
}

// WaitSealed waits locally for the exact authorized attachment to become
// immutable. The owner must call Finish on success, even if cancellation
// occurs after acquisition. Waiting neither allocates a reservation nor
// keeps a transfer alive. A failed or consumed receipt cannot be reacquired.
func (a *Association) WaitSealed(ctx context.Context, parent Frame, req Transfer) (Token, []byte, error) {
	if parent.Op.Epoch == 0 || parent.Op.Serial == 0 || !req.valid(parent, BusinessLane) && !req.valid(parent, ControlLane) {
		return Token{}, nil, ErrDenied
	}
	r := &a.inbound
	for {
		r.mu.Lock()
		if a.ctx.Err() != nil {
			r.mu.Unlock()
			return Token{}, nil, ErrClosed
		}
		if err := ctx.Err(); err != nil {
			r.mu.Unlock()
			return Token{}, nil, err
		}
		if s := r.find(&parent, &req); s != nil {
			if s.request != req || s.internal != parent.Internal || s.phase > 2 {
				r.mu.Unlock()
				return Token{}, nil, ErrDenied
			}
			if s.phase == 2 {
				s.phase = 3
				token, data := s.token, s.data
				r.mu.Unlock()
				return token, data, nil
			}
		}
		if r.changed == nil {
			r.changed = make(chan struct{})
		}
		ready := r.changed
		r.mu.Unlock()
		select {
		case <-ready:
		case <-a.ctx.Done():
			return Token{}, nil, ErrClosed
		case <-ctx.Done():
			return Token{}, nil, ctx.Err()
		}
	}
}
