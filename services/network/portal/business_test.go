package portal

import (
	"bytes"
	"context"
	"crypto/sha256"
	"errors"
	"slices"
	"testing"
	"time"
)

func TestInteropLayouts(t *testing.T) {
	async := make([]byte, 56)
	le.PutUint64(async, 4)
	le.PutUint64(async[8:], 7)
	ack := le.AppendUint64(nil, 7)
	for _, tt := range []struct {
		call       Call
		size       int
		result     Result
		resultSize int
	}{
		{Call{Values: ack}, 72, Result{}, 80},
		{Call{Values: async, Selectors: []Selector{{16, 1, 3}, {24, 2, 4}}}, 152, Result{}, 80},
		{Call{Values: make([]byte, 12), Parts: []Part{{2, 0, 4096, Token{}}}}, 100, Result{Value: 257, Parts: []Part{{2, 0, 257, Token{3, 4}}}}, 104},
		{Call{Values: make([]byte, 40)}, 104, Result{Payload: make([]byte, 64)}, 144},
	} {
		b, e := tt.call.MarshalBinary()
		if e != nil || len(b)+HeaderSize != tt.size {
			t.Fatal(tt, e)
		}
		c, e := ParseCall(b)
		if e != nil || !bytes.Equal(c.Values, tt.call.Values) || !slices.Equal(c.Parts, tt.call.Parts) || !slices.Equal(c.Selectors, tt.call.Selectors) {
			t.Fatal(e)
		}
		if _, e = ParseCall(append(b, 0)); e == nil {
			t.Fatal("trailing")
		}
		if len(c.Selectors) > 0 {
			f := Frame{Op: Op{4, 7}}
			fields := []Field{{16, 1}, {24, 2}}
			if !c.Signature(f, 56, true, fields) {
				t.Fatal("signature")
			}
			c.Selectors[1].Offset++
			if c.Signature(f, 56, true, fields) {
				t.Fatal("misplaced selector")
			}
			b[8+16] = 1
			if _, e := ParseCall(b); e == nil {
				t.Fatal("untranslated handle")
			}
			c = tt.call
		}
		b, e = tt.result.MarshalBinary()
		if e != nil || len(b)+HeaderSize != tt.resultSize {
			t.Fatal(e)
		}
		result, e := ParseResult(b)
		if e != nil || !result.Fits(c) {
			t.Fatal("result", e)
		}
		if len(result.Parts) > 0 {
			result.Parts[0].Bytes = 4097
			if result.Fits(c) {
				t.Fatal("output exceeds limit")
			}
		}
	}
	b := Binding{ID{1, 2}, ID{1, 3}, ID{1, 4}, 1, Ref{ID{2, 1}, 0}, 1, "glenda.io.File@1.0.0", []uint32{1, 2}}
	v, e := b.MarshalBinary()
	if e != nil || len(v) != 92+len(b.Protocol)+8 {
		t.Fatal(e)
	}
	if _, e := ParseBinding(v); e != nil {
		t.Fatal(e)
	}
	le.PutUint32(v[len(v)-4:], 1)
	if _, e := ParseBinding(v); e == nil {
		t.Fatal("duplicate method")
	}
}
func bulkConfig(c *Config) {
	c.Authorize = func(p Peer, f Frame, t Transfer) bool { return p == c.Remote && t.Index == 0 && t.Mode == 1 }
	c.Classify = func(_ Peer, lane uint8, f Frame) Class {
		if f.Kind == MemberMessage || f.Kind == Bulk && lane == ControlLane {
			return Member
		}
		return New
	}
	c.Command = func(_ context.Context, _ Peer, _ uint8, f Frame) ([]byte, int32) { return f.Body, 0 }
	c.MemberOp = func() (Op, error) { return Op{c.Self.Boot, 99}, nil }
}
func TestPreapprovedSeal(t *testing.T) {
	a, b := configs(t)
	bulkConfig(&a)
	bulkConfig(&b)
	approved := bytes.Repeat([]byte("control"), 5000)
	want := sha256.Sum256(approved)
	b.SealDigest = func(Peer, Frame, Transfer) [32]byte { return want }
	b.MaxStaging = uint64(len(approved))
	x, y, e := pair(t, a, b)
	if e != nil {
		t.Fatal(e)
	}
	defer x.Close()
	defer y.Close()
	ctx, cancel := context.WithTimeout(t.Context(), 4*time.Second)
	defer cancel()
	f := Frame{Op: Op{8, 1}, Kind: Control, Internal: true, Method: 73, Remaining: Unlimited}
	req := Transfer{Purpose: 4, Mode: 1, Bytes: uint64(len(approved)), Context: ID{3, 7}}
	wrong := bytes.Clone(approved)
	wrong[len(wrong)-1]++
	token, err := x.Copy(ctx, f, req, wrong)
	if err != RemoteError(-5) || !token.Valid() {
		t.Fatal(token, err)
	}
	if _, err := y.Take(token, f, req); err != ErrDenied {
		t.Fatal(err)
	}
	if phase, _, err := x.Status(ctx, f, BusinessLane, token); err != nil || phase != 4 {
		t.Fatal(phase, err)
	}
	f.Op.Serial++
	token, err = x.Copy(ctx, f, req, approved)
	if err != nil {
		t.Fatal(err)
	}
	data, err := y.Take(token, f, req)
	if err != nil || !bytes.Equal(data, approved) {
		t.Fatal(err)
	}
	if err := y.Finish(token); err != nil {
		t.Fatal(err)
	}
}

func TestBulkCommands(t *testing.T) {
	a, b := configs(t)
	bulkConfig(&a)
	bulkConfig(&b)
	x, y, e := pair(t, a, b)
	if e != nil {
		t.Fatal(e)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 4*time.Second)
	defer cancel()
	data := bytes.Repeat([]byte("GlendaAB"), 8192)
	for _, f := range []Frame{
		{Kind: MemberMessage, Method: 1, Body: data, Remaining: Unlimited},
		{Kind: Control, Internal: true, Op: Op{7, 4}, Method: 50, Body: data, Remaining: Unlimited},
	} {
		r, e := x.Command(ctx, f)
		if e != nil || r.Status != 0 || !bytes.Equal(r.Body, data) {
			t.Fatal(e, r.Status, len(r.Body))
		}
	}
	parent := Frame{SID: 77, Op: Op{3, 8}, Remaining: Unlimited}
	req := Transfer{1, 1, 0, uint64(len(data)), ID{3, 7}}
	token, e := x.Copy(ctx, parent, req, data)
	if e != nil {
		t.Fatal(e)
	}
	bad := parent
	bad.SID++
	if _, e := y.Take(token, bad, req); !errors.Is(e, ErrDenied) {
		t.Fatal(e)
	}
	raw, e := y.Take(token, parent, req)
	if e != nil || !bytes.Equal(raw, data) {
		t.Fatal(e)
	}
	if err := x.Release(ctx, parent, 2, token); !errors.Is(err, RemoteError(-10)) {
		t.Fatal(err)
	}
	if e := y.Finish(token); e != nil {
		t.Fatal(e)
	}
	phase, next, e := x.Status(ctx, parent, 2, token)
	if e != nil || phase != 4 || next != 65536 {
		t.Fatal(phase, next, e)
	}
	for i := 0; i < 2; i++ {
		if e := x.Release(ctx, parent, 2, token); e != nil {
			t.Fatal(e)
		}
	}
	if _, e = y.Take(token, parent, req); !errors.Is(e, ErrDenied) {
		t.Fatal(e)
	}
	// Interrupt a second transfer before SEAL. The original token must
	// neither grant a caller access nor remain meaningful on another link.
	parent.Op.Serial++
	reply, e := x.transfer(ctx, 2, parent, Begin, req.encode(), time.Now())
	if e != nil {
		t.Fatal(e)
	}
	token = getToken(reply)
	b1 := append(le.AppendUint64(reply, 0), data[:3]...)
	if _, e := x.transfer(ctx, 2, parent, Chunk, b1, time.Now()); e != nil {
		t.Fatal(e)
	}
	if _, e := x.transfer(ctx, 2, parent, Chunk, b1, time.Now()); !errors.Is(e, RemoteError(Conflict)) {
		t.Fatal(e)
	}
	if _, e = y.Take(token, parent, req); !errors.Is(e, ErrDenied) {
		t.Fatal(e)
	}
	x.Close()
	y.Close()
	_, other, e := pair(t, a, b)
	if e != nil {
		t.Fatal(e)
	}
	if _, e = other.Take(token, parent, req); !errors.Is(e, ErrDenied) {
		t.Fatal(e)
	}
}
