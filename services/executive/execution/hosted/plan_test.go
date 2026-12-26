package hosted

import (
	"runtime"
	"sync"
	"testing"
)

func two(t testing.TB) (*Plan, Task, Task) {
	t.Helper()
	p := new(Plan)
	k := Key{7, 3}
	a, b := Task{k, 100, 1}, Task{k, 101, 2}
	if p.Init(k, 2) != OK || p.Register(a, 0) != OK || p.Register(b, 0) != OK {
		t.Fatal("init")
	}
	return p, a, b
}
func TestMoveWhilePending(t *testing.T) {
	p, a, b := two(t)
	d, _ := p.Select(a, 0)
	if _, s := p.Select(a, 1); s != Denied {
		t.Fatal(s)
	}
	if _, s := p.Select(b, 0); s != Busy {
		t.Fatal(s)
	}
	f, s := p.Return(d, 99, 42, 5)
	if s != OK {
		t.Fatal(s)
	}
	if _, s := p.Return(d, 99, 43, 5); s != Stale {
		t.Fatal(s)
	}
	if p.Stopped(a) != Busy || p.Moved(a, 0, 1) != Busy {
		t.Fatal("pending stop")
	}
	run, _ := p.Select(b, 0)
	if _, s := p.Return(run, 0, 0, 0); s != OK {
		t.Fatal(s)
	}
	if p.Complete(f, 7) != OK {
		t.Fatal("completion")
	}
	if _, s := p.Prepare(f, 100); s != Denied {
		t.Fatal(s)
	}
	r, s := p.Prepare(f, 99)
	if s != OK || p.Again(r, 6) != OK {
		t.Fatal(s)
	}
	if p.Commit(r) != Stale || p.Complete(f, 7) != Stale || p.Refresh(f, 100, 6) != Denied || p.Refresh(f, 99, 5) != Stale {
		t.Fatal("work race")
	}
	if _, s := p.Prepare(f, 99); s != Busy {
		t.Fatal(s)
	}
	if p.Refresh(f, 99, 7) != OK {
		t.Fatal("status")
	}
	r, s = p.Prepare(f, 99)
	if s != OK || r.Value != 7 || r.Seen != 7 || p.Commit(r) != OK || p.Commit(r) != Stale {
		t.Fatal(r)
	}
	if p.Stopped(a) != OK || p.Moved(a, 0, 1) != OK {
		t.Fatal("move")
	}
	if _, s := p.Select(a, 0); s != Denied {
		t.Fatal(s)
	}
	d, s = p.Select(a, 1)
	if s != OK {
		t.Fatal(s)
	}
	if _, s := p.Select(b, 0); s != OK {
		t.Fatal(s)
	}
	if p.Stop(a.Key) != OK || p.Drained() || p.Exit(a) != Busy {
		t.Fatal("unconfirmed stop")
	}
	if _, s := p.Return(d, 0, 0, 0); s != OK {
		t.Fatal(s)
	}
	if p.Exit(a) != OK || p.Drained() {
		t.Fatal("B still running")
	}
}
func TestCompletionStopRaces(t *testing.T) {
	for i := 0; i < 256; i++ {
		p, a, b := two(t)
		d, _ := p.Select(a, 0)
		f, _ := p.Return(d, 31, 77, 8)
		var lock sync.Mutex
		var wg sync.WaitGroup
		var accepted int
		var sent Resume
		start := make(chan struct{})
		// The service serializes each event independently. Force competing
		// producers to race through all legal arrival orders.
		for op := 0; op < 5; op++ {
			wg.Add(1)
			go func() {
				defer wg.Done()
				<-start
				lock.Lock()
				defer lock.Unlock()
				switch op {
				case 0, 1:
					if p.Complete(f, uint64(op)+1) == OK {
						accepted++
					}
				case 2:
					p.Stop(a.Key)
				case 3:
					sent, _ = p.Prepare(f, 31)
				case 4:
					if _, s := p.Prepare(f, 32); s != Denied {
						t.Error(s)
					}
				}
			}()
		}
		close(start)
		if i%32 == 0 {
			runtime.GC()
		}
		wg.Wait()
		if accepted > 1 || p.Exit(b) != OK || p.Drained() {
			t.Fatal(accepted)
		}
		if sent.ID == 0 {
			sent, _ = p.Prepare(f, 31)
		}
		if sent.ID == 0 || p.Commit(sent) != OK || p.Commit(sent) != Stale {
			t.Fatal(sent)
		}
		if !sent.Terminate {
			if _, s := p.Select(a, 0); s != Denied {
				t.Fatal(s)
			}
			if p.Stopped(a) != OK || p.Exit(a) != OK {
				t.Fatal("stop after reply")
			}
		}
		if !p.Drained() || p.Complete(f, 1) != Stale {
			t.Fatal("late callback")
		}
	}
}
func BenchmarkHandoff(b *testing.B) {
	p, a, _ := two(b)
	b.ReportAllocs()
	for i := uint64(1); i <= uint64(b.N); i++ {
		from := (i - 1) % 2
		d, s := p.Select(a, from)
		if s != OK {
			b.Fatal(s)
		}
		f, s := p.Return(d, 31, i, i)
		if s != OK || p.Complete(f, i) != OK {
			b.Fatal(s)
		}
		r, s := p.Prepare(f, 31)
		if s != OK || p.Commit(r) != OK || p.Stopped(a) != OK || p.Moved(a, from, 1-from) != OK {
			b.Fatal(s)
		}
	}
}

func TestBudgetInterruptRetainsChoice(t *testing.T) {
	p, a, b := two(t)
	d, _ := p.Select(a, 0)
	if _, s := p.Return(d, 0, 0, 0); s != OK {
		t.Fatal(s)
	}
	if _, s := p.Select(b, 0); s != Busy {
		t.Fatal(s)
	}
	next, s := p.Select(a, 0)
	if s != OK || next.Decision <= d.Decision {
		t.Fatal(next, s)
	}
	if _, s := p.Return(d, 0, 0, 0); s != Stale {
		t.Fatal(s)
	}
	if _, s := p.Return(next, 0, 0, 0); s != OK {
		t.Fatal(s)
	}
	if p.Stopped(a) != OK {
		t.Fatal("stop")
	}
	if _, s := p.Select(b, 0); s != OK {
		t.Fatal(s)
	}
}
