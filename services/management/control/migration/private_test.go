package migration

import (
	"context"
	"testing"
	"time"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

func TestPrivateReservationIsPinned(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	for _, lost := range []error{portal.ErrClosed, portal.ErrUnknown, portal.RemoteError(-20)} {
		calls := 0
		err := retryUntil(ctx, make(chan struct{}), func() error {
			calls++
			return lost
		})
		if err != lost || calls != 1 {
			t.Fatalf("indeterminate reservation was retried: %v (%d calls)", err, calls)
		}
	}
	closed := make(chan struct{})
	err := retryUntil(ctx, closed, func() error {
		close(closed)
		return control.ErrAgain
	})
	if err != portal.ErrClosed {
		t.Fatalf("lost association: %v", err)
	}
}

type privatePlatform struct {
	movePlatform
	read, written int
}

func (p *privatePlatform) Regions(uint64) ([][4]uint64, error) {
	return [][4]uint64{{0x3600000, 2 << 20, 3, 0}, {0x3800000, 256 << 10, 3, 2 << 20}, {0x4000000, 4096, 3, 4 << 20}}, nil
}

func (p *privatePlatform) ReadPage(pid, va uint64, dst []byte) error {
	if pid != 2 || p.node != 1 || p.stopped.Load() != 1 || p.retired.Load() != 0 {
		return ErrInvalid
	}
	for i := range dst {
		dst[i] = byte((va + uint64(i)) % 251)
	}
	p.read += len(dst)
	return nil
}

func (p *privatePlatform) WritePage(pid, va uint64, src []byte) error {
	if pid != 2 || p.node != 2 || p.started.Load() != 0 || p.installed.Load() != 0 {
		return ErrInvalid
	}
	for i, v := range src {
		if v != byte((va+uint64(i))%251) {
			return ErrInvalid
		}
	}
	p.written += len(src)
	return nil
}

func TestStoppedPrivateMove(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	makeNode := func(id uint64) (*Move, *privatePlatform) {
		p := &privatePlatform{movePlatform: movePlatform{node: id}}
		c := MoveConfig{PrivateMode: 1, Local: id, Platform: p, Faults: true, Profile: [8]uint64{183, 2, 520, 4},
			App: [16]byte{1}, Build: digest, Admit: func() bool { return true }, Log: t.Logf}
		m, err := NewMove(c)
		if err != nil {
			t.Fatal(err)
		}
		c.Growth = p
		if _, err = NewMove(c); err == nil {
			t.Fatal("concurrent growth accepted with private memory")
		}
		return m, p
	}
	a, source := makeNode(1)
	b, target := makeNode(2)
	connectMoves(t, ctx, a, b)
	errs := make(chan error, 2)
	go func() { errs <- a.Run(ctx) }()
	go func() { errs <- b.Run(ctx) }()
	for range 2 {
		if err := <-errs; err != nil {
			t.Error(err)
			cancel()
		}
	}
	if source.read != (2<<20)+(256<<10)+4096 || source.read != target.written ||
		source.retired.Load() != 1 || target.started.Load() != 1 || target.installed.Load() != 1 {
		t.Fatalf("read=%d written=%d started=%d retired=%d", source.read, target.written, target.started.Load(), source.retired.Load())
	}
}

func TestPrivateCopyHasOneExactNextFragment(t *testing.T) {
	x := &moveObject{region: Mapping{Length: fragmentBytes + 4096, Offset: 8192, Policy: 2, Backing: Ref{ID: ID{Issuer: 5, Serial: 8}, Sub: 4}}}
	first, last := x.fragment(0, 2), x.fragment(1, 2)
	if x.copy.permits(x, first, 2) {
		t.Fatal("received before local bind")
	}
	x.copy.bound.Store(true)
	if !x.copy.permits(x, first, 2) || x.copy.permits(x, last, 2) || x.copy.permits(x, first, 3) {
		t.Fatal("wrong order or transport accepted")
	}
	x.copy.next.Store(1)
	if x.copy.permits(x, first, 2) || !x.copy.permits(x, last, 2) {
		t.Fatal("old extent accepted")
	}
	b, err := x.encodePart(1, make([]byte, 4096))
	if err != nil {
		t.Fatal(err)
	}
	if _, err = x.decodePart(1, b); err != nil {
		t.Fatal(err)
	}
	for _, index := range []int{4, 8, 24, 32, 40, 44, 56, 64, 72} {
		b[index] ^= 1
		if _, err = x.decodePart(1, b); err == nil {
			t.Fatalf("accepted changed fragment metadata at %d", index)
		}
		b[index] ^= 1
	}
	x.copy.next.Store(2)
	if x.copy.permits(x, last, 2) {
		t.Fatal("repeated after completion")
	}
}
