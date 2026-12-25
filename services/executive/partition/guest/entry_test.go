package guest

import (
	"testing"
	"unsafe"
)

func TestBootView(t *testing.T) {
	p := new(page)
	call := func(op, a, b, c, d uint64) uint64 {
		p.header[4], p.header[5], p.header[6], p.header[7] = a, b, c, d
		return Entry(op, uint64(uintptr(unsafe.Pointer(p))))
	}
	e := call(1, 99, persona, 0, 0)
	if e != 1 || call(1, 100, persona, 0, 0) != busy {
		t.Fatal("view ownership")
	}
	root := e<<10 | persona<<5 | vfs
	volume := e<<10 | 5<<5 | block
	if call(2, e, 99, vfs, root) != denied || call(2, e, 98, block, volume) != stale || call(2, e, 99, block, volume+32) != denied {
		t.Fatal("wrong authority")
	}
	if call(2, e, 99, block, volume) != 0 || call(2, e, 99, vfs, root) != 0 || call(3, e, 99, persona, 0) != 1<<block|1<<vfs {
		t.Fatal("import")
	}
	if call(4, e, 99, 1, 0) != denied || call(4, e, 99, persona, 0) != 0 || call(1, 99, persona, 0, 0) != 2 || call(3, 2, 99, persona, 0) != 0 || call(2, 2, 99, block, volume) != denied {
		t.Fatal("old view")
	}
}
