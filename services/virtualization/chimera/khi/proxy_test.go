package khi

import (
	m "glenda/services/virtualization/chimera/manager"
	"testing"
)

func TestTypedFileLifecycle(t *testing.T) {
	for _, mode := range []Backend{Hosted, Hardware} {
		for _, outcome := range []string{"read", "abort", "late", "malformed", "unknown"} {
			t.Run(outcome, func(t *testing.T) {
				c, a, u := typedRing(t, mode)
				if _, s := c.BindExport(Export{7, 1, m.GuestOperator, 0}); s != Unsupported {
					t.Fatal(s)
				}
				p, s := c.BindExport(Export{7, 1, m.FileLookup, 0})
				if s != OK {
					t.Fatal(s)
				}
				if _, s := c.Submit(Call{Session: 1}); s != Denied {
					t.Fatal(s)
				}
				var seq uint16
				offer := func() { seq++; le.PutUint16(a[130:], seq) }
				reply := func(token uint64, v, out []byte, want Status) Reply {
					b := a[512:]
					copy(b, u[512:576])
					le.PutUint16(b[6:], 2)
					le.PutUint32(b[40:], uint32(len(v)))
					le.PutUint32(b[44:], 0)
					le.PutUint32(b[48:], uint32(len(out)))
					le.PutUint64(b[56:], token)
					copy(b[64:], v)
					copy(b[64+len(v):], out)
					le.PutUint32(a[264:], uint32(64+len(v)+len(out)))
					le.PutUint16(a[388:], seq)
					r, s := p.Collect()
					if s != want {
						t.Fatalf("seq=%d status=%v want=%v", seq, s, want)
					}
					return r
				}
				offer()
				values := make([]byte, 20)
				values[0] = 1
				values[8] = 2
				values[16] = 2
				open := Call{Session: 1, Method: 1, Grant: true, Values: values, Input: []byte("/a")}
				if _, s := p.Submit(8, open); s != Denied {
					t.Fatal(s)
				}
				if _, s := p.Submit(7, open); s != OK {
					t.Fatal(s)
				}
				if _, s := p.Submit(7, open); s != Stale {
					t.Fatal(s)
				}
				if string(u[596:598]) != "/a" {
					t.Fatal("open payload")
				}
				want := Status(OK)
				if outcome == "late" {
					p.Revoke(1)
					want = Stale
				}
				reply(42, values[:16], nil, want)
				read := Call{Session: 42, Method: 1, Values: make([]byte, 12), OutputCapacity: 2}
				read.Values[8] = 2
				if _, s := p.Submit(7, read); s != Denied {
					t.Fatal(s)
				}
				if outcome != "late" {
					if s := p.Delivered(42, outcome != "abort"); s != OK {
						t.Fatal(s)
					}
					if outcome != "abort" {
						offer()
						if _, s := p.Submit(7, read); s != OK {
							t.Fatal(s)
						}
						if outcome == "malformed" {
							reply(0, []byte{1, 0, 0, 0}, []byte("xy"), Fault)
							if _, s := p.Submit(7, read); s != Closed {
								t.Fatal(s)
							}
							return
						}
						got := reply(0, []byte{2, 0, 0, 0}, []byte("xy"), OK)
						if string(got.Output) != "xy" {
							t.Fatal(got)
						}
						p.Revoke(1)
					}
				}
				offer()
				if _, s := p.Cleanup(); s != OK || le.Uint32(u[544:]) != 2 || le.Uint64(u[536:]) != 42 {
					t.Fatal(s)
				}
				if _, s := p.Cleanup(); s != Busy {
					t.Fatal(s)
				}
				if outcome == "unknown" {
					return
				}
				reply(0, nil, nil, OK)
				if id, s := p.Cleanup(); id != 0 || s != OK {
					t.Fatal(id, s)
				}
			})
		}
	}
}
func TestTypedAgentAndAccess(t *testing.T) {
	e := Export{1, 1, m.AgentExecute, 2}
	v := make([]byte, 20)
	v[0] = 2
	v[8] = 1
	v[12] = 9
	v[16] = 4
	input := []byte{1, 0, 0, 0, 1, 0, 0, 0, 'a'}
	c := Call{Session: 1, Method: 1, Values: v, Input: input, OutputCapacity: 4}
	if _, ok := check(e, e.Scope, c); !ok {
		t.Fatal("run")
	}
	for _, off := range []int{0, 8, 12, 16} {
		v[off]++
		if _, ok := check(e, e.Scope, c); ok {
			t.Fatal(off)
		}
		v[off]--
	}
	input[8] = 0
	if _, ok := check(e, e.Scope, c); ok {
		t.Fatal("NUL")
	}
	c = Call{Session: 1, Method: 2, Grant: true, Values: make([]byte, 24)}
	c.Values[0] = 1
	c.Values[8] = 1
	c.Values[16] = 2
	if _, ok := check(e, m.AccessTerminal, c); ok {
		t.Fatal("widening")
	}
	if _, ok := check(e, m.AccessTunnel, c); !ok {
		t.Fatal("tunnel")
	}
	c.Values[16] = 3
	if _, ok := check(e, m.AccessTunnel, c); ok {
		t.Fatal("slot")
	}
}
