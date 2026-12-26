package khi

import "testing"

func TestTypedGrants(t *testing.T) {
	for _, mode := range []Backend{Hardware, Hosted} {
		c, a, u := typedRing(t, mode)
		grant := func(n uint16, session, token uint64) Status {
			le.PutUint16(a[130:], n)
			op := make([]byte, 16)
			op[0] = byte(n)
			id, s := c.Submit(Call{Session: session, Method: 2, Grant: true, Values: op})
			if s != OK || id != uint64(n) {
				t.Fatal(id, s)
			}
			req := u[512:592]
			if string(req[:4]) != "KHR1" || le.Uint64(req[8:]) != 9 || le.Uint64(req[24:]) != session {
				t.Fatal("wire request")
			}
			copy(a[512:], req)
			le.PutUint16(a[518:], 2)
			le.PutUint64(a[568:], token)
			le.PutUint16(a[388:], n)
			reply, s := c.Collect()
			if s == OK && (reply.Token != token || reply.Serial != id) {
				t.Fatal(reply)
			}
			return s
		}
		if s := grant(1, 1, 2); s != OK {
			t.Fatal(s)
		}
		if _, s := c.Submit(Call{Session: 2}); s != Denied {
			t.Fatal("pending grant usable")
		}
		if c.ConfirmGrant(2) != OK || grant(2, 2, 3) != OK || c.RevokeGrant(2) != OK || c.ConfirmGrant(3) != Stale || c.ConfirmGrant(2) != Stale {
			t.Fatal("revocation")
		}
		if s := grant(3, 1, 2); s != Fault {
			t.Fatal("token reuse", s)
		}
	}
}

func typedRing(t *testing.T, mode Backend) (*Channel, []byte, []byte) {
	t.Helper()
	b := fixture()
	b.Offered |= 128
	const rw, ro = 0x42000000, 0x42001000
	regions := []Region{{rw, page, 3, 3, 2}, {ro, page, 4, 1, 2}}
	b.Regions = append(b.Regions, regions...)
	x := setup(t, mode, b)
	config := make([]byte, 32)
	putWords(config, 9, 0, 64, 64)
	if _, s := x.h.Attach(DeviceSpec{Type: 2, Transport: 3, Queues: 2, Config: config, Data: regions}); s != OK {
		t.Fatal(s)
	}
	x.call(OK, req(Accept, 7, 3, b.Offered))
	x.call(OK, req(Features, 1, 1, 0))
	x.call(OK, req(QueueSet, 1, 1, 8<<32, rw, rw+128, ro))
	x.call(OK, req(QueueSet, 1, 1, 8<<32|1, rw+256, rw+386, ro+256))
	x.call(OK, req(DeviceState, 1, 1, 1))
	a, u := make([]byte, page), make([]byte, page)
	c, s := x.h.BindChannel(1, 1, []ChannelMemory{{regions[0], a}, {regions[1], u}})
	if s != OK {
		t.Fatal(s)
	}
	if _, s := c.Send([]byte("raw")); s != Unsupported {
		t.Fatal(s)
	}
	putWords(a, ro+512, 192|2<<32)
	putWords(a[256:], rw+512, 80)
	return c, a, u
}
