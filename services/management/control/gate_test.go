package control

import "testing"

type inspect struct {
	endpoints                 map[Peer]*Gate
	mismatch, absent, missing bool
	pages                     int
}

func (i *inspect) Page(p Peer, q Request) (Page, error) {
	i.pages++
	raw, err := i.endpoints[p].Handle(a, q)
	if err != nil {
		return Page{}, err
	}
	out, err := ParsePage(raw)
	if i.missing {
		out.Blockers = nil
		out.Next = End
	}
	return out, err
}
func (i *inspect) Confirm(p Peer, q Request) (Request, error) {
	r, err := i.endpoints[p].Receipt()
	if i.mismatch {
		r.Version++
	}
	return r, err
}
func (i *inspect) Complete(source Peer, gate uint64, expected []Peer) bool {
	return !i.absent && source == a && gate == 2 && len(expected) == 2
}

func TestEvacuation(t *testing.T) {
	e1, e2, e3 := env{self: a}, env{self: b}, env{self: c}
	src, err := OpenGate(e1.local(), root, a, []Peer{b, c})
	ok(t, err)
	dst, err := OpenGate(e2.local(), root, a, nil)
	ok(t, err)
	other, err := OpenGate(e3.local(), root, a, nil)
	ok(t, err)
	in := &inspect{endpoints: map[Peer]*Gate{b: dst, c: other}}
	pending := Blocker{root, b, Branch, Participants, 7}
	ok(t, dst.Track(pending))
	if !dst.CanActivate(pending) {
		t.Fatal("missing registration")
	}
	q := Request{Method: 40, Object: root, Op: op, Expected: a.Boot, Source: a, Gate: 2}
	for _, g := range []*Gate{src, dst, other} {
		call(t, g, a, q)
	}
	if dst.CanActivate(pending) || dst.Track(pending) == nil {
		t.Fatal("late import")
	}
	r1, err := dst.Receipt()
	ok(t, err)
	call(t, src, b, r1)
	if src.Review(in) == nil {
		t.Fatal("missing service")
	}
	r2, err := other.Receipt()
	ok(t, err)
	call(t, src, c, r2)
	if src.Review(in) == nil {
		t.Fatal("pending permission")
	}
	in.missing = true
	if src.Review(in) == nil {
		t.Fatal("omitted blocker")
	}
	in.missing = false
	if dst.Release(pending, func(Blocker) bool { return false }) == nil {
		t.Fatal("missing proof")
	}
	ok(t, dst.Release(pending, func(Blocker) bool { return true }))
	if src.Review(in) == nil {
		t.Fatal("changed version")
	}
	r3, err := dst.Receipt()
	ok(t, err)
	call(t, src, b, r3)
	reject(t, src, b, r1)
	in.mismatch = true
	if src.Review(in) == nil {
		t.Fatal("missing second receipt")
	}
	in.mismatch = false
	in.absent = true
	if src.Review(in) == nil {
		t.Fatal("absence not verified")
	}
	in.absent = false
	ok(t, src.Review(in))
	for _, changed := range [][]Peer{{}, {b}, {b, {Node: c.Node, Boot: c.Boot + 1}}} {
		if _, err := OpenGate(e1.local(), root, a, changed); err != ErrDenied {
			t.Fatalf("changed deployment recovered shutdown authority: %v", err)
		}
	}
	src, err = OpenGate(e1.local(), root, a, []Peer{c, b})
	ok(t, err)
	src, err = OpenGate(e1.local(), root, a, nil)
	ok(t, err)
	if !src.CanShutdown() || src.CanActivate(pending) {
		t.Fatal("shutdown unstable")
	}
}

func TestMapState(t *testing.T) {
	for phase := Preparing; phase <= Settled; phase++ {
		raw := State{Peer: a, Phase: phase}.Bytes()
		if _, err := ParseState(raw); err == nil {
			t.Fatal("generic zero generation")
		}
		_, err := ParseStateFor(8, raw)
		want := phase == Preparing || phase == Prepared || phase == Draining || phase == Aborted
		if (err == nil) != want {
			t.Fatal(phase, err)
		}
	}
}
