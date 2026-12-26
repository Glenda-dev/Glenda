package platform

import (
	"bytes"
	"errors"
	"io"
	"testing"
)

type storage struct {
	durable, pending []byte
	fault, calls     int
}

func newStorage() *storage {
	return &storage{durable: make([]byte, 2*bank), pending: make([]byte, 2*bank)}
}
func (s *storage) ReadAt(p []byte, off int64) (int, error) {
	return bytes.NewReader(s.durable).ReadAt(p, off)
}
func (s *storage) WriteAt(p []byte, off int64) (int, error) {
	s.calls++
	if s.calls == s.fault {
		return copy(s.pending[off:], p[:len(p)/2]), io.ErrShortWrite
	}
	return copy(s.pending[off:], p), nil
}
func (s *storage) Sync() error {
	s.calls++
	if s.calls == s.fault {
		return errors.New("injected flush error")
	}
	copy(s.durable, s.pending)
	return nil
}

func TestGenerationSurvivesPriorSlotOverwrite(t *testing.T) {
	d := newStorage()
	s := Store{Disk: d}
	if v, e := s.Load(); v != nil || e != nil {
		t.Fatal(v, e)
	}
	old := []byte("committed")
	for _, data := range [][]byte{[]byte("initial"), old} {
		if err := s.Save(data); err != nil {
			t.Fatal(err)
		}
	}
	for phase := 1; phase <= 4; phase++ {
		copy(d.pending, d.durable)
		next := Store{Disk: d}
		if _, err := next.Load(); err != nil {
			t.Fatal(err)
		}
		d.calls = 0
		d.fault = phase
		if next.Save([]byte("partial")) == nil || next.Save([]byte("uncertain")) == nil {
			t.Fatal("accepted uncertain write", phase)
		}
		restored := Store{Disk: d}
		if got, err := restored.Load(); !bytes.Equal(got, old) || err != nil {
			t.Fatal(phase, string(got), err)
		}
	}
	d.fault = 0
	if err := s.Save([]byte("next")); err != nil {
		t.Fatal(err)
	}
	for _, pos := range []int{0, 8, 55, 68, 511, 512, 514} {
		d.durable[bank+pos] ^= 1
		if _, err := (&Store{Disk: d}).Load(); err == nil {
			t.Fatalf("accepted corrupt sector at %d", pos)
		}
		d.durable[bank+pos] ^= 1
	}
}

func TestPortStoreIsIndependent(t *testing.T) {
	d := &storage{durable: make([]byte, 25<<20), pending: make([]byte, 25<<20)}
	for i := range d.pending {
		d.pending[i] = 0x55
	}
	clear(d.pending[20<<20 : 24<<20])
	copy(d.durable, d.pending)
	p := PortStore(d)
	if _, err := p.Load(); err != nil {
		t.Fatal(err)
	}
	if _, err := p.Load(); err != nil {
		t.Fatal("journal reopen", err)
	}
	if p.Save(make([]byte, (2<<20)-header+1)) == nil {
		t.Fatal("oversized bank accepted")
	}
	for _, v := range []string{"prepared", "committed"} {
		if err := p.Save([]byte(v)); err != nil {
			t.Fatal(err)
		}
	}
	if data, err := PortStore(d).Load(); err != nil || string(data) != "committed" {
		t.Fatal(err, data)
	}
	for i, b := range d.durable {
		if (i < 20<<20 || i >= 24<<20) && b != 0x55 {
			t.Fatal("out of range", i)
		}
	}
}

func TestJournalReopensAndRefusesRollback(t *testing.T) {
	d := newStorage()
	s := Store{Disk: d}
	for range 2 {
		if v, e := s.Load(); v != nil || e != nil {
			t.Fatal(v, e)
		}
	}
	if e := s.Save([]byte("record")); e != nil {
		t.Fatal(e)
	}
	for range 2 {
		if v, e := s.Load(); string(v) != "record" || e != nil {
			t.Fatal(v, e)
		}
	}
	clear(d.durable)
	if _, e := s.Load(); e == nil || s.Save([]byte("oops")) == nil {
		t.Fatal("selector rollback")
	}
}
