package khi

import (
	m "glenda/services/virtualization/chimera/manager"
	"slices"
	"testing"
)

func TestProxyUnorderedAndLostClose(t *testing.T) {
	for _, mode := range []Backend{Hosted, Hardware} {
		for _, result := range []Status{OK, Unknown} {
			c, avail, used := typedRing(t, mode)
			p, s := c.BindExport(Export{7, 99, m.FileLookup, 0})
			if s != OK {
				t.Fatal(s)
			}
			if _, s = p.Retire(); s != Busy {
				t.Fatal("unproved drain", s)
			}
			const owner = 7
			var requestSeq, replySeq uint16
			offer := func() {
				requestSeq++
				le.PutUint16(avail[130:], requestSeq)
			}
			open := func(op byte) []byte {
				offer()
				v := make([]byte, 20)
				v[0] = 99
				v[8] = op
				v[16] = 1
				serial, s := p.Submit(owner, Call{Session: 1, Method: 1, Grant: true, Values: v, Input: []byte("x")})
				if serial != uint64(op) || s != OK {
					t.Fatal(serial, s)
				}
				return slices.Clone(used[512:592])
			}
			reply := func(header []byte, token uint64, want Status) {
				b := avail[512:]
				copy(b, header)
				le.PutUint16(b[6:], 2)
				le.PutUint32(b[40:], uint32(len(header)-64))
				le.PutUint32(b[44:], 0)
				le.PutUint64(b[56:], token)
				le.PutUint32(avail[264:], uint32(len(header)))
				replySeq++
				le.PutUint16(avail[388:], replySeq)
				r, s := p.Collect()
				if s != want || r.Serial != le.Uint64(header[16:]) {
					t.Fatal(r, s)
				}
			}
			a, b := open(1), open(2)
			reply(b, 32, OK)
			if p.Delivered(32, false) != OK {
				t.Fatal("rejected delivery")
			}
			offer()
			if id, s := p.Cleanup(); s != OK || id != 3 || le.Uint64(used[536:]) != 32 {
				t.Fatal("blocked behind older live request", s, id)
			}
			// Drop this close reply, then let the earlier independent grant
			// arrive. Its owner can still close, with no replay of serial 3.
			reply(a, 31, OK)
			if p.Delivered(31, true) != OK || p.Revoke(1) != OK {
				t.Fatal("admission")
			}
			offer()
			if id, s := p.Cleanup(); s != OK || id != 4 || le.Uint64(used[536:]) != 31 {
				t.Fatal(id, s)
			}
			reply(slices.Clone(used[512:576]), 0, OK)
			if _, s := p.Cleanup(); s != Busy {
				t.Fatal("missing cleanup responsibility", s)
			}
			x := &harness{T: t, h: c.host, q: c.host.ring}
			x.call(Pending, req(DeviceState, 1, 1, 2))
			job, ok := c.host.Claim()
			if !ok {
				t.Fatal("reset owner")
			}
			if _, s := p.Retire(); s != Busy {
				t.Fatal("premature pin release", s)
			}
			if c.host.Settle(job.ID, result) != OK {
				t.Fatal("settle")
			}
			ids, s := p.Retire()
			if result == Unknown {
				if s != Busy || len(c.memory) == 0 || len(p.requests) != 1 {
					t.Fatal("isolation lost ownership", s)
				}
			} else {
				if !slices.Equal(ids, []uint64{3}) || s != Unknown || c.memory != nil {
					t.Fatal("lost close reconciliation", ids, s)
				}
				if _, s := p.Retire(); s != Stale {
					t.Fatal("duplicate unknown", s)
				}
				if p.Delivered(31, true) != Stale {
					t.Fatal("retired session")
				}
			}
		}
	}
}
