package nginx

import (
	"context"
	"glenda/services/network/portal"
	"testing"
)

type selectPages struct {
	waitPages
	data   [384]byte
	writes int
}

func (p *selectPages) ReadAt(addr uint64, dst []byte) error {
	if addr >= 384 || copy(dst, p.data[addr:]) != len(dst) {
		return portal.ErrDenied
	}
	return nil
}
func (p *selectPages) WriteAt(addr uint64, src []byte) error {
	if addr >= 384 || copy(p.data[addr:], src) != len(src) {
		return portal.ErrDenied
	}
	p.writes++
	return nil
}
func (p *selectPages) PollLocal(fd int32, mask uint32) (uint32, error) {
	if fd != 9 || mask != 1 {
		return 0, portal.ErrDenied
	}
	return 1, nil
}

func testRemoteSelect(t *testing.T, ctx context.Context, a *Service, fd uint64) {
	t.Helper()
	m := new(selectPages)
	wire := make([]byte, 56)
	le.PutUint64(wire, Wait)
	le.PutUint32(wire[8:], 192)
	for i, addr := range []uint64{32, 64, 96, 128, 160} {
		le.PutUint64(wire[12+8*i:], addr)
	}
	le.PutUint32(wire[52:], 1)
	le.PutUint64(m.data[168:], 8)
	m.data[33] = 2
	bit := byte(1 << (fd % 8))
	for _, offset := range []uint64{32, 64, 96} {
		m.data[offset+fd/8] = bit
	}
	call := func(ticket, code, value uint64) {
		t.Helper()
		r, e := a.Handle(ctx, Request{Ticket: ticket, PID: 3, TID: 3, Handle: Wait, Method: 3, Payload: wire}, m)
		if e != nil || r.Business != code || r.Value != value || r.Forwarded {
			t.Fatalf("%+v %v", r, e)
		}
	}
	call(700, 0, 3)
	if m.writes != 3 || m.data[33] != 2 || m.data[32+fd/8] != bit || m.data[64+fd/8] != bit || m.data[96+fd/8] != 0 {
		t.Fatal("select output")
	}
	m.data[55] |= 128
	before := m.data
	call(701, badfd, 0)
	if m.writes != 3 || m.data != before {
		t.Fatal("EBADF altered input")
	}
	m.data[160] = 1
	call(702, unsupported, 0)
}
