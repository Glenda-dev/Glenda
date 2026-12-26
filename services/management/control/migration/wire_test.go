package migration

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"glenda/services/management/control"
	"glenda/services/network/portal"
	"testing"
)

var id = ID{Issuer: 7, Serial: 11}
var ref = Ref{ID: id, Sub: 5}
var peer = Peer{Node: 1, Boot: 8}
var other = Peer{Node: 2, Boot: 9}
var op = Op{Epoch: 17, Serial: 19}
var digest = sha256.Sum256([]byte("state"))

func TestCommandVectors(t *testing.T) {
	block := Block{Token{Slot: 2, Generation: 8}, 136, digest}
	commit := Choice{Decision: control.Commit}
	for _, v := range []struct {
		method uint32
		body   any
		size   int
	}{
		{50, PrepareThread{1, peer, other, id, 2, 1, id}, 180},
		{51, StageThread{1, Block{block.Token, 536, digest}}, 156},
		{52, ReportThread{1, 0, 2, digest}, 140},
		{53, DecideThread{commit, 9, digest}, 140},
		{60, PrepareMap{1, 5, block}, 164},
		{61, ReportMap{2, 1, 0, id}, 124},
		{62, SealMap{3, 0, 4096}, 116},
		{63, PublishMap{commit, 4, 9, block}, 172},
		{70, HoldWait{ref, op, peer, other, 12}, 172},
		{71, RouteWait{commit, id, 12}, 124},
		{72, PreparePair{Key{1, 0, ref, 4}, Key{2, 0, ref, 8}, 1, 9, 7, 0, 0}, 196},
		{73, DecidePair{commit, 1, 1, 1, Block{block.Token, 96, digest}}, 172},
	} {
		q := Request{v.method, op, ref, 8, v.body}
		f, e := q.Command(portal.Unlimited)
		if e != nil || len(f.Body)+60 != v.size {
			t.Fatal(q, e, len(f.Body)+60)
		}
		p, e := ParseCommand(f)
		if e != nil || p != q {
			t.Fatal(q, e)
		}
		for i := 0; i < len(f.Body); i++ {
			if _, e = ParseRequest(q.Method, q.Op, f.Body[:i]); e == nil {
				t.Fatal("truncated", i)
			}
		}
		if _, e = ParseRequest(q.Method, q.Op, append(f.Body, 0)); e == nil {
			t.Fatal("trailing bytes")
		}
		f.Internal = false
		if _, e = ParseCommand(f); e == nil {
			t.Fatal("missing internal mark")
		}
	}
	if len((State{Phase: control.Active, Generation: 1, Peer: peer}).Bytes())+60 != 100 {
		t.Fatal("State size")
	}
	a := Request{60, op, ref, 8, PrepareMap{1, 5, block}}
	da, _ := a.ContentDigest()
	block.Token.Generation++
	a.Body = PrepareMap{1, 5, block}
	db, _ := a.ContentDigest()
	if da != db {
		t.Fatal("new transfer token created a new decision")
	}
	for m, v := range map[uint32]any{
		50: PrepareThread{1, peer, peer, id, 2, 1, id},
		52: ReportThread{2, 1, 1, digest},
		53: DecideThread{commit, 8, digest},
		60: PrepareMap{1, 1, Block{}},
		62: SealMap{1, ^uint64(0), 1},
		63: PublishMap{Choice{1, 2}, 4, 9, block},
		72: PreparePair{Key{1, 0, ref, 3}, Key{2, 0, ref, 8}, 1, 9, 7, 0, 0},
		73: DecidePair{commit, 1, ^uint32(0), 1, Block{}},
	} {
		if (Request{m, op, ref, 8, v}).Valid() {
			t.Fatal("accepted invalid", m)
		}
	}
}
func rec(kind uint16, items ...any) Record {
	return Record{Kind: kind, Owner: ref, Generation: 8, Parts: 1, Cut: 12, Entries: items}
}
func wire(t *testing.T, r Record) []byte {
	t.Helper()
	b, e := r.MarshalBinary()
	if e != nil {
		t.Fatal(r.Kind, e)
	}
	x, e := ParseRecord(b)
	if e != nil {
		t.Fatal(r.Kind, e)
	}
	c, e := x.MarshalBinary()
	if e != nil || !bytes.Equal(b, c) {
		t.Fatal("round trip", r.Kind)
	}
	return b
}
func TestContextVectors(t *testing.T) {
	for _, v := range []struct{ machine, kind, ext, size uint64 }{
		{62, 0, 0, 536}, {62, 1, 576, 1112}, {62, 1, 832, 1368}, {183, 2, 520, 1056}, {243, 3, 264, 800}, {258, 4, 272, 808},
	} {
		c := Context{Machine: v.machine, PC: 0x10000, SP: 0x20000, TLS0: 0x30000, ExtKind: v.kind, ExtBytes: v.ext}
		switch c.Machine {
		case 243:
			c.Reg[2] = c.SP
			c.Reg[4] = c.TLS0
		case 258:
			c.Reg[3] = c.SP
			c.Reg[2] = c.TLS0
		}
		th := Thread{ThreadPrefix{id, 4, id, digest, digest, 7, 2, 0, c}, make([]byte, v.ext)}
		b := wire(t, rec(4, th))
		if uint64(len(b)) != v.size {
			t.Fatal(v, len(b))
		}
		req := Request{51, op, ref, 8, StageThread{12, Block{Token{Slot: 1, Generation: 2}, v.size, sha256.Sum256(b)}}}
		target := Target{id, id, 4, c.Machine, c.ExtKind, c.ExtBytes, digest, digest, func(x Thread) bool { return x.Point == 7 && x.Context.PC == 0x10000 }}
		if _, e := req.Thread(b, target); e != nil {
			t.Fatal(e)
		}
		target.CPUProfile[8]++
		if _, e := req.Thread(b, target); e == nil {
			t.Fatal("wrong CPU profile")
		}
		target.CPUProfile = digest
		target.Check = nil
		if _, e := req.Thread(b, target); e == nil {
			t.Fatal("unverified stop point")
		}
		for _, off := range []int{0, 6, 40, 52, 64 + 116, 64 + 120 + 56, 64 + 120 + 320} {
			b[off] ^= 1
			if _, e := ParseRecord(b); e == nil {
				t.Fatal(v, off)
			}
			b[off] ^= 1
		}
	}
}
func TestAllEntries(t *testing.T) {
	b := wire(t, rec(5, Mapping{4096, 8192, ref, 0, 3, 3, 1, 2, 0}))
	if len(b) != 136 {
		t.Fatal(len(b))
	}
	q := Request{60, op, ref, 8, PrepareMap{12, 1, Block{Token{Slot: 3, Generation: 1}, 136, sha256.Sum256(b)}}}
	if _, e := q.Mapping(b); e != nil {
		t.Fatal(e)
	}
	b[len(b)-1] ^= 1
	if _, e := q.Mapping(b); e == nil {
		t.Fatal("corruption accepted")
	}
	detail, _ := binary.Append(nil, le, Key{1, 0, ref, 4})
	detail = le.AppendUint64(detail, 1)
	for k, v := range map[uint16]any{
		1:  Manifest{8, 0, 1, ref, 8, 1},
		2:  Execution{id, 8, id, ref, ref, Ref{}, 5, 2, 1},
		3:  Directory{ref, 1, peer, 2, 0, Ref{}},
		6:  Data{0, []byte("abc")},
		7:  Handle{HandlePrefix{14, ref, id, 8, 1}, "glenda.io.File@1.0.0", []uint32{1, 4}},
		8:  Descriptor{0, 0, 1, ref, id},
		9:  Wait{WaitPrefix{ref, op, 9, ref, ref, 0, 96, 1, 1, 1, 0, 0, Ref{}}, detail},
		10: Progress{ProgressPrefix{op, ref, ref, 0, 16, 8, 4, 0, 0}, []uint64{5, 11}},
		11: Claim{op, ref, ref, 1, 1, 0, 2, Event{op, 0, 2, 0, 0, 1, 0}},
		12: Interest{op, 0, 4, 1, ref, 1, 1, 1, 0, 1, 8, 0},
		13: Pipe{1, 1, 65536, 5, 9, ref},
		14: Index{ref, ref, 8, 6, 0},
	} {
		b := wire(t, rec(k, v))
		for i := 0; i < len(b); i++ {
			if _, e := ParseRecord(b[:i]); e == nil {
				t.Fatal(k, i)
			}
		}
		le.PutUint32(b[48:], ^uint32(0))
		if _, e := ParseRecord(b); e == nil {
			t.Fatal("bad count", k)
		}
	}
}
func TestSnapshot(t *testing.T) {
	m := wire(t, rec(1, Manifest{6, 0, 2, ref, 8, 2}))
	d := rec(6, Data{0, []byte("abcd")})
	d.Parts = 2
	first := wire(t, d)
	d.Part = 1
	d.Entries[0] = Data{4, []byte("efgh")}
	last := wire(t, d)
	s := Snapshot{SpaceSchema, ref, 8, 12, uint64(len(m) + len(first) + len(last)), func(r []Record) bool { return len(r) == 3 }}
	tr := control.Transfer{Schema: SpaceSchema, NewGen: 9}
	if !s.Validate(tr, [][]byte{append(m[:len(m):len(m)], first...), last}) {
		t.Fatal("valid snapshot")
	}
	d.Entries[0] = Data{3, []byte("efgh")}
	for _, b := range [][][]byte{{m, first}, {m, last, first}, {m, first, first}, {m, first, wire(t, d)}, {m, first, last, last}, {m[:16], m[16:], first, last}} {
		if s.Validate(tr, b) {
			t.Fatal("accepted inconsistent snapshot")
		}
	}
	s.ReservedBytes--
	if s.Validate(tr, [][]byte{m, first, last}) {
		t.Fatal("capacity")
	}
}
