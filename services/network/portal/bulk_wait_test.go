package portal

import (
	"context"
	"runtime"
	"testing"
	"time"
)

func waitStarted(t *testing.T, a *Association) {
	t.Helper()
	until := time.Now().Add(time.Second)
	for time.Now().Before(until) {
		a.inbound.mu.Lock()
		pending := a.inbound.changed != nil
		a.inbound.mu.Unlock()
		if pending {
			return
		}
		runtime.Gosched()
	}
	t.Fatal("receiver did not arm")
}

func sealWord(t *testing.T, a *Association, f Frame, id Token) {
	t.Helper()
	body := make([]byte, 24)
	putToken(body, id)
	f.Method, f.Body = Chunk, append(body, []byte("contents")...)
	if _, status := a.bulk(BusinessLane, f); status != 0 {
		t.Fatal(status)
	}
	le.PutUint64(body[16:], 8)
	f.Method, f.Body = Seal, body
	if _, status := a.bulk(BusinessLane, f); status != 0 {
		t.Fatal(status)
	}
}

func TestWaitSealedBeforeBegin(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	a := receiverFixture(4)
	parent := Frame{Internal: true, Op: Op{1, 1}}
	req := Transfer{Purpose: 4, Mode: 1, Bytes: 8, Context: ID{1, 1}}
	type result struct {
		token Token
		data  []byte
		err   error
	}
	ch := make(chan result, 2)
	for range 2 {
		go func() {
			tok, data, err := a.WaitSealed(ctx, parent, req)
			ch <- result{tok, data, err}
		}()
	}
	waitStarted(t, a)
	other, _, unrelated := stagedFixture(t, a, 2)
	sealWord(t, a, other, unrelated)
	f, _, id := stagedFixture(t, a, 1)
	select {
	case res := <-ch:
		t.Fatal("unrelated seal or unfinished reservation", res)
	default:
	}
	sealWord(t, a, f, id)
	winners := 0
	for range 2 {
		r := <-ch
		if r.err == nil {
			if r.token != id || string(r.data) != "contents" {
				t.Fatal("wrong attachment", r)
			}
			winners++
		} else if r.err != ErrDenied {
			t.Fatal(r.err)
		}
	}
	if winners != 1 || a.Finish(id) != nil {
		t.Fatal("wrong number of owners", winners)
	}
	if _, _, err := a.WaitSealed(ctx, parent, req); err != ErrDenied {
		t.Fatal("retired", err)
	}
	releaseFixture(t, a, other, unrelated)
	if a.inbound.used != 0 {
		t.Fatal("staging leak")
	}
}

func TestWaitSealedTermination(t *testing.T) {
	for _, name := range []string{"cancel", "close", "release", "mismatch"} {
		t.Run(name, func(t *testing.T) {
			a := receiverFixture(2)
			a.cfg.Registry = new(Registry)
			a.ctx, a.cancel = context.WithCancel(t.Context())
			defer a.cancel()
			ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
			defer cancel()
			f, req, id := stagedFixture(t, a, 1)
			if name == "mismatch" {
				req.Bytes++
			}
			ch := make(chan error, 1)
			go func() { _, _, err := a.WaitSealed(ctx, f, req); ch <- err }()
			if name != "mismatch" {
				waitStarted(t, a)
			}
			want := error(ErrDenied)
			switch name {
			case "cancel":
				cancel()
				want = context.Canceled
			case "close":
				a.Close()
				want = ErrClosed
			case "release":
				releaseFixture(t, a, f, id)
			}
			if err := <-ch; err != want {
				t.Fatal(name, err)
			}
			if name == "cancel" || name == "mismatch" {
				sealWord(t, a, f, id)
				req.Bytes = 8
				got, _, err := a.WaitSealed(t.Context(), f, req)
				if err != nil || got != id || a.Finish(id) != nil {
					t.Fatal("transfer consumed by failed wait", err)
				}
			}
		})
	}
}
