package guest

import (
	"testing"
	"unsafe"
)

func TestControlPair(t *testing.T) {
	a, c := allocate(1, 1), allocate(1, 1)
	a.peer, c.peer = c.id, a.id
	a.peerCred = credential{2, 1000, 1000}
	c.peerCred = a.peerCred
	defer func() {
		a.id, c.id = 0, 0
		for _, id := range controlPair {
			if s := find(id); s != nil {
				s.id = 0
			}
		}
		controlPair = [2]uint64{}
	}()
	var p page
	p[3], p[4], p[5], p[28], p[29] = 16384, 4, 1, 1000, 1000
	img := [2048]uint64{0x231434e47, 4, 2046: a.id, 2047: c.id}
	b := loan{unsafe.Pointer(&img)}
	c.used = 7
	if p.control(b) != -16 {
		t.Fatal("unread data crossed handover")
	}
	c.used = 0
	if p.control(b) != 0 {
		t.Fatal("export")
	}
	img[2046], img[2047] = 0, 0
	p[5] = 2
	if p.control(b) != 0 || img[2046] == a.id || img[2047] == c.id {
		t.Fatal("local endpoint was not rebound")
	}
	peer := find(img[2046])
	if peer == nil || peer.peer != img[2047] || peer.peerCred != c.peerCred {
		t.Fatal("lost peer")
	}
	p[4], img[1] = 5, 5
	if p.control(b) != 0 || img[2046] != peer.id {
		t.Fatal("endpoint reallocated")
	}
}
