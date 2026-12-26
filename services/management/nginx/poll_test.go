package nginx

import (
	"context"
	"sync/atomic"
	"testing"
	"time"

	"glenda/services/network/network/stream"
	"glenda/services/network/portal"
)

type overlappingPoll struct {
	Streams
	active, peak, calls atomic.Int32
	ready               chan struct{}
}

func (s *overlappingPoll) Poll(ctx context.Context, id uint64, flags uint32) (uint32, error) {
	n := s.active.Add(1)
	defer s.active.Add(-1)
	for old := s.peak.Load(); n > old && !s.peak.CompareAndSwap(old, n); old = s.peak.Load() {
	}
	if s.calls.Add(1) == 4 {
		close(s.ready)
	}
	select {
	case <-s.ready:
	case <-ctx.Done():
		return 0, ctx.Err()
	}
	if id == 8 {
		return 0, portal.ErrClosed
	}
	if id%2 == 0 {
		return flags & stream.Readable, nil
	}
	return flags & stream.Writable, nil
}

func TestReadinessBoundedOverlap(t *testing.T) {
	ctx, stop := context.WithTimeout(t.Context(), 2*time.Second)
	defer stop()
	s := &overlappingPoll{ready: make(chan struct{})}
	a := authority{tcp: s, fds: make(map[uint32]*descriptor)}
	ep := &descriptor{kind: epoll, watches: make(map[watchKey]*watch)}
	a.fds[FirstFD] = ep
	for i := uint32(1); i <= 63; i++ {
		fd := FirstFD + i
		a.fds[fd] = &descriptor{kind: conn, id: uint64(i), object: uint64(i)}
		ep.watches[watchKey{fd, a.fds[fd]}] = &watch{mask: 5 | 1<<30, cookie: uint64(i)}
	}
	ep.watches[watchKey{fd: 3}] = &watch{mask: 1 | 1<<31, cookie: 100}
	q := operation{limit: 4096, in: le.AppendUint32(le.AppendUint32(nil, 3), 1)}
	q.arg[0] = FirstFD
	r := a.scan(ctx, q)
	if r.code != 0 || r.value != 64 || len(r.out) != 64*16 || s.peak.Load() != 4 || s.calls.Load() != 63 || s.active.Load() != 0 {
		t.Fatal(r.code, r.value, s.peak.Load(), s.calls.Load())
	}
	seen := map[uint64]bool{}
	for i := 0; i < len(r.out); i += 16 {
		mask, key := le.Uint32(r.out[i:]), le.Uint64(r.out[i+8:])
		want := uint32(1)
		if key == 8 {
			want = 8
		} else if key%2 != 0 {
			want = 4
		}
		if seen[key] || mask != want {
			t.Fatal("wrong event", key, mask)
		}
		seen[key] = true
	}
	if r = a.scan(ctx, q); r.code != 0 || r.value != 0 || s.calls.Load() != 63 {
		t.Fatal("duplicated edge or rearmed one-shot", r, s.calls.Load())
	}
}
