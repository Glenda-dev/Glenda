package portal

import (
	"context"
	"fmt"
	"testing"
)

func receiverFixture(limit int) *Association {
	return &Association{ctx: context.Background(), cfg: Config{MaxTransfers: limit, MaxStaging: 4096, Authorize: func(Peer, Frame, Transfer) bool { return true }}}
}

func stagedFixture(tb testing.TB, a *Association, i int) (Frame, Transfer, Token) {
	tb.Helper()
	req := Transfer{Purpose: 4, Mode: 1, Bytes: 8, Context: ID{1, uint64(i)}}
	f := Frame{Kind: Bulk, Internal: true, Method: Begin, Op: Op{1, uint64(i)}, Remaining: Unlimited, Body: req.encode()}
	raw, status := a.bulk(BusinessLane, f)
	if status != 0 || len(raw) != 16 {
		tb.Fatal("begin", i, status)
	}
	return f, req, getToken(raw)
}

func releaseFixture(tb testing.TB, a *Association, f Frame, t Token) {
	tb.Helper()
	f.Method, f.Body = Release, make([]byte, 16)
	putToken(f.Body, t)
	if _, status := a.bulk(BusinessLane, f); status != 0 {
		tb.Fatal("release", status)
	}
}

// BenchmarkTransferHistory times an exact duplicate BEGIN at the end of
// a long-lived association. Setup, transport and payload I/O are excluded.
func BenchmarkTransferHistory(b *testing.B) {
	for _, n := range []int{1, 128, 1024, 4096} {
		b.Run(fmt.Sprintf("records=%d", n), func(b *testing.B) {
			a := receiverFixture(n)
			for i := 1; i < n; i++ {
				f, _, t := stagedFixture(b, a, i)
				releaseFixture(b, a, f, t)
			}
			f, _, want := stagedFixture(b, a, n)
			b.ReportAllocs()
			b.ResetTimer()
			for b.Loop() {
				r, status := a.bulk(BusinessLane, f)
				if status != 0 || getToken(r) != want {
					b.Fatal(status)
				}
			}
		})
	}
}

// BenchmarkTransferLifecycle includes creating and retiring distinct
// reservations. It exposes bookkeeping and allocation costs on new Ops.
func BenchmarkTransferLifecycle(b *testing.B) {
	var a *Association
	req := Transfer{Purpose: 4, Mode: 1, Bytes: 32, Context: ID{1, 1}}
	f := Frame{Kind: Bulk, Internal: true, Op: Op{Epoch: 1}, Method: Begin, Remaining: Unlimited, Body: req.encode()}
	b.ReportAllocs()
	for b.Loop() {
		if f.Op.Serial%4096 == 0 {
			a = receiverFixture(4096)
		}
		f.Op.Serial++
		token, status := a.bulk(BusinessLane, f)
		if status != 0 {
			b.Fatal(status)
		}
		release := f
		release.Method, release.Body = Release, token
		if _, status = a.bulk(BusinessLane, release); status != 0 {
			b.Fatal(status)
		}
	}
}
