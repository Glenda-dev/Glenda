package remote

import (
	"bytes"
	"context"
	"errors"
	"io"
	"slices"
	"testing"

	"glenda/services/management/control"
)

func TestViewCoalescingEvictionAndPartialRead(t *testing.T) {
	data := make([]byte, (viewPages+3)*pageBytes)
	for i := range data {
		data[i] = byte(i % 251)
	}
	v := readCache{pages: make(map[int64][]byte)}
	reader := bytes.NewReader(data)
	var requests int
	read := func(dst []byte, off int64) (int, error) {
		return v.read(dst, off, int64(len(data)), func(p []byte, at int64) error {
			requests++
			if at%pageBytes != 0 || len(p)%pageBytes != 0 || len(p) > maxPart {
				t.Fatal("unbounded fetch", at, len(p))
			}
			_, err := reader.ReadAt(p, at)
			return err
		})
	}
	check := func(off, n int) {
		out := make([]byte, n)
		k, e := read(out, int64(off))
		want := data[off:min(len(data), off+n)]
		if k != len(want) || !bytes.Equal(out[:k], want) || k == n && e != nil || k < n && e != io.EOF {
			t.Fatalf("off=%d n=%d got=%d err=%v", off, n, k, e)
		}
		clear(out) // output aliasing must not corrupt the next hit
	}
	check(17, 65536)
	check(22, 65530)
	if requests != 1 || v.stats.HitBytes != 65530 || v.stats.FetchedBytes != 17*pageBytes {
		t.Fatal(requests, v.stats)
	}
	check(0, len(data)+3)
	if len(v.pages) != viewPages || v.stats.Evictions != 3 {
		t.Fatal(len(v.pages), v.stats)
	}
	before := requests
	check(0, pageBytes)
	if requests != before+1 {
		t.Fatal("oldest retained")
	}
	fault := errors.New("device read")
	dst := bytes.Repeat([]byte{0xa5}, 2*pageBytes)
	n, e := v.read(dst, 0, int64(len(data)), func([]byte, int64) error { return fault })
	if n != pageBytes || !errors.Is(e, fault) || dst[n] != 0xa5 || v.pages[1] != nil {
		t.Fatal(n, e)
	}
}

func TestSnapshotBoundAndPreimage(t *testing.T) {
	raw := make([]byte, (viewPages+2)*pageBytes)
	for i := range raw {
		raw[i] = byte(i % 251)
	}
	orig := slices.Clone(raw)
	device := bytes.NewReader(raw)
	s := snapshot{before: make(map[int64][]byte)}
	if err := s.capture(device, pageBytes-1, 2); err != nil {
		t.Fatal(err)
	}
	clear(raw[:2*pageBytes])
	if err := s.capture(device, pageBytes-5, 7); err != nil {
		t.Fatal(err)
	}
	buf := slices.Clone(raw[13 : 3*pageBytes])
	s.restore(buf, 13)
	if !bytes.Equal(buf, orig[13:3*pageBytes]) {
		t.Fatal("preimage changed after overlapping write")
	}
	if err := s.capture(device, 0, viewPages*pageBytes); err != nil {
		t.Fatal(err)
	}
	if err := s.capture(device, viewPages*pageBytes-1, 2); !errors.Is(err, control.ErrAgain) || len(s.before) != viewPages {
		t.Fatal("snapshot quota", err)
	}
	if err := s.capture(device, 0, pageBytes); err != nil {
		t.Fatal("existing preimage must still be usable", err)
	}
	bad := snapshot{before: make(map[int64][]byte)}
	if err := bad.capture(bytes.NewReader(raw[:5]), 0, 1); err != io.ErrUnexpectedEOF || len(bad.before) != 0 {
		t.Fatal("partial preimage", err)
	}
}

// Exercise a real scoped BIND, reverse BULK, independent live client and
// C's mutation path. Restore these scratch sectors before mounting ext4.
func checkReadView(t *testing.T, ctx context.Context, x [4]*Exercise, live *Client) {
	t.Helper()
	if _, err := x[1].OpenReadView(ctx); !errors.Is(err, control.ErrDenied) {
		t.Fatal("unexpected reader", err)
	}
	view, err := x[2].OpenReadView(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer view.Close()
	if _, err = x[2].OpenReadView(ctx); err == nil {
		t.Fatal("unbounded view lease")
	}
	writer, err := x[1].OpenBlocks(ctx, false)
	if err != nil {
		t.Fatal(err)
	}
	defer writer.Close()
	off := int64(DataBytes - 2*pageBytes - 13)
	original := make([]byte, pageBytes+22)
	if _, err = live.ReadAt(original, off); err != nil {
		t.Fatal(err)
	}
	if _, err = view.WriteAt([]byte{0}, off); err == nil {
		t.Fatal("writable snapshot")
	}
	if _, err = view.ReadAt(make([]byte, 13), off); err != nil {
		t.Fatal(err)
	}
	changed := slices.Clone(original)
	for i := range changed {
		changed[i] ^= 0xaa
	}
	if _, err = writer.WriteAt(changed, off); err != nil {
		t.Fatal(err)
	}
	if err = writer.Discard(off+pageBytes, 17); err != nil {
		t.Fatal(err)
	}
	clear(changed[pageBytes : pageBytes+17])
	out := make([]byte, len(original))
	if _, err = live.ReadAt(out, off); err != nil || !bytes.Equal(out, changed) {
		t.Fatal("normal read not live", err)
	}
	if _, err = view.ReadAt(out, off); err != nil || !bytes.Equal(out, original) {
		t.Fatal("mixed versions", err)
	}
	first := view.CacheStats()
	if _, err = view.ReadAt(out, off); err != nil || !bytes.Equal(out, original) {
		t.Fatal(err)
	}
	after := view.CacheStats()
	if first.Fetches != 2 || after.Fetches != first.Fetches || after.HitBytes-first.HitBytes != uint64(len(out)) || after.Generation != 40 {
		t.Fatal(first, after)
	}
	if err = view.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err = view.ReadAt(out, off); err == nil {
		t.Fatal("closed view served a cache hit")
	}
	current, err := x[2].OpenReadView(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = current.ReadAt(out, off); err != nil || !bytes.Equal(out, changed) {
		t.Fatal("bind inherited cached data", err)
	}
	if err = current.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err = writer.WriteAt(original, off); err != nil {
		t.Fatal(err)
	}
	if err = writer.Sync(); err != nil {
		t.Fatal(err)
	}
}
