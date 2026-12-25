//go:build !glendaguest

package guest

import "testing"

func TestAbortPartialBindings(t *testing.T) {
	for isa, va := range map[uint64]uint64{62: blkVA + 0x800000, 183: blkVA + 512, 243: blkVA + 0x800000} {
		for bound := 0; bound <= 2; bound++ {
			h := setup(t, isa)
			start := func() uint64 { return h.invoke(1, required|waitRoles, arena, 1, 73) }
			e := start()
			if e != 1 {
				t.Fatal("start")
			}
			if bound == 0 {
				if int64(h.invoke(2, e, blkVA, identity, 0)) >= 0 {
					t.Fatal("missing disk")
				}
			} else {
				if h.invoke(2, e, blkVA, identity, 2) != block {
					t.Fatal("disk")
				}
				if bound == 1 && int64(h.invoke(2, e, va, identity, 0)) >= 0 {
					t.Fatal("missing net")
				}
				if bound == 2 && h.invoke(2, e, va, identity, 1) != net {
					t.Fatal("net")
				}
			}
			h.failRole, h.failOp = device, 3
			if h.invoke(4, e, 0, 0, 0) != denied || start() != busy {
				t.Fatal("lost charge")
			}
			h.failRole = 0
			if h.invoke(4, e, 0, 0, 0) != 0 || h.nested(1, device, 4, e, 0, 0, 0) != stale ||
				h.nested(1, resource, 4, e, 73, e<<10|5<<5|block, 5) != stale ||
				start() != e+1 || h.invoke(4, e, 0, 0, 0) != stale || h.invoke(4, e+1, 0, 0, 0) != 0 {
				t.Fatal("abort/reuse", isa, bound)
			}
		}
	}
}
