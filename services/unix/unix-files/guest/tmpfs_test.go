//go:build !glendaguest

package guest

import (
	"runtime"
	"testing"
	"unsafe"
)

// Walk the independent slot table as well as the hash chains. A hard link
// is a named slot with no mode, and an open unlinked node has no name.
func verifyRamNames(t *testing.T, r *ramFS) {
	t.Helper()
	var seen [2048]bool
	for k, head := range r.heads {
		prev := uint16(0)
		for j := head; j != 0; j = r.chain[j] {
			n := &r.nodes[j]
			if j < 4 || seen[j] || r.previous[j] != prev || n.length == 0 || int(n.bucket()) != k {
				t.Fatalf("invalid link in bucket %d at slot %d", k, j)
			}
			seen[j], prev = true, j
		}
	}
	for j := 4; j < len(seen); j++ {
		if seen[j] != (r.nodes[j].length != 0) || !seen[j] && (r.previous[j] != 0 || r.chain[j] != 0) {
			t.Fatalf("inconsistent slot %d", j)
		}
	}
}

func TestRamCollisionChain(t *testing.T) {
	r, b := new(ramFS), new(buffer)
	if size := unsafe.Sizeof(*r); size > 16<<20 {
		t.Fatalf("exceeds volatile grant: %d", size)
	} else {
		t.Logf("volatile layout %d bytes", size)
	}
	// Deliberately fill a single chain, including its tail, with valid names.
	sample := ramNode{parent: runRoot, length: 6}
	slot := 4
	for i := 0; slot < len(r.nodes) && i < 1<<25; i++ {
		for k := 0; k < 6; k++ {
			b[k] = 'A' + byte(i>>(5*k)&31)
		}
		copy(sample.name[:], b[:6])
		if sample.bucket() != 0 {
			continue
		}
		r.setName(uint16(slot), runRoot, b, 0, 6)
		slot++
	}
	if slot != len(r.nodes) {
		t.Fatal("incomplete collision set")
	}
	verifyRamNames(t, r)
	for j := 4; j < len(r.nodes); j++ {
		copy(b[:], r.nodes[j].name[:6])
		if r.find(runRoot, b, 0, 6) != ramBase+uint64(j) || r.find(shmRoot, b, 0, 6) != 0 {
			t.Fatal("wrong name or parent")
		}
	}
	for _, j := range []uint16{4, 1023, 2047} {
		copy(b[:], r.nodes[j].name[:6])
		r.detach(j)
		if r.find(runRoot, b, 0, 6) != 0 {
			t.Fatal("stale name")
		}
		r.setName(j, shmRoot, b, 0, 6)
		verifyRamNames(t, r)
	}
}

func TestRamNamespaceChanges(t *testing.T) {
	var pin runtime.Pinner
	defer pin.Unpin()
	r, b := new(ramFS), new(buffer)
	pin.Pin(r)
	pin.Pin(b)
	var p page
	p[2], p[3] = uint64(uintptr(unsafe.Pointer(b))), uint64(len(b))
	p[32], p[33] = uint64(uintptr(unsafe.Pointer(r))), 16<<20
	if p.ram() != r {
		t.Fatal("grant")
	}
	call := func(want, op, id, arg uint64, name, extra string) {
		t.Helper()
		n := copy(b[:], name)
		m := copy(b[n:], extra)
		if got := r.operate(&p, op, id, arg, uint64(n), uint64(m)); got != want {
			t.Fatalf("op %d %q %q: got %d want %d", op, name, extra, int64(got), int64(want))
		}
		verifyRamNames(t, r)
	}
	a, d, f, h := ramBase+4, ramBase+5, ramBase+6, ramBase+7
	call(a, 7, runRoot, 0040700, "a", "")
	call(d, 7, runRoot, 0040700, "d", "")
	call(f, 7, a, 0100600, "f", "")
	call(h, 7, d, 0100600, "f", "")
	call(0, 21, h, 0, "", "")
	call(0, 11, a, d, "f", "f")
	call(f, 23, d, 0, "f", "")
	call(noEntry, 23, a, 0, "f", "")
	call(f, 10, d, f, "link", "")
	call(0, 11, d, d, "f", "link")
	call(0, 9, d, 0, "f", "")
	call(f, 23, d, 0, "link", "")
	call(0, 22, h, 0, "", "")
	call(h, 7, shmRoot, 0100600, "link", "")
	call(crossDevice, 11, d, shmRoot, "link", "link")
	call(^uint64(38), 11, runRoot, runRoot, "a", "d")
	call(0, 11, runRoot, runRoot, "d", "a")
	call(noEntry, 23, runRoot, 0, "d", "")
	call(d, 23, runRoot, 0, "a", "")
	call(f, 23, d, 0, "link", "")
	r.discard(runRoot)
	verifyRamNames(t, r)
	call(noEntry, 23, runRoot, 0, "a", "")
	call(h, 23, shmRoot, 0, "link", "")
	call(a, 7, runRoot, 0100600, "a", "")
}

func TestRamMaxNameAndSlotReuse(t *testing.T) {
	r, b := new(ramFS), new(buffer)
	for i := 0; i < 255; i++ {
		b[i] = byte('a' + i%26)
	}
	r.setName(4, runRoot, b, 0, 255)
	copy(b[255:510], b[:255])
	b[509] = '!'
	r.setName(5, runRoot, b, 255, 255)
	if r.find(runRoot, b, 0, 255) != ramBase+4 || r.find(runRoot, b, 255, 255) != ramBase+5 ||
		r.find(runRoot, b, 0, 254) != 0 {
		t.Fatal("length or tail not checked")
	}
	r.setName(4, shmRoot, b, 0, 255)
	if r.find(runRoot, b, 0, 255) != 0 || r.find(shmRoot, b, 0, 255) != ramBase+4 {
		t.Fatal("stale parent")
	}
	verifyRamNames(t, r)
}
