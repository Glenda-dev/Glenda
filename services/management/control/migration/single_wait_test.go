package migration

import "testing"

func TestSingleWait(t *testing.T) {
	q, d := NewWordQueues(8), NewWordQueues(8)
	k := Key{2, 0, ref, 4}
	r := testRegistration(k, 1)
	grant := SingleWait{Op{Epoch: 1, Serial: 3}, Peer{Node: 1, Boot: 1}, Peer{Node: 2, Boot: 2}, r}
	var a, b SingleCut
	if q.Register(k, 8) != nil {
		t.Fatal("key")
	}
	if _, err := q.Begin(r); err != nil {
		t.Fatal(err)
	}
	if _, err := a.SealSingle(q, grant); err == nil {
		t.Fatal("unresolved comparison")
	}
	if got, err := q.Complete(r, 1); err != nil || got != Waiting {
		t.Fatal(got, err)
	}
	rec, err := a.SealSingle(q, grant)
	if err != nil {
		t.Fatal(err)
	}
	if got, e := a.SealSingle(q, grant); e != nil || got != rec {
		t.Fatal("lost seal")
	}
	if _, e := q.Wake(Op{Epoch: 3, Serial: 4}, k, 8, 1); e == nil {
		t.Fatal("old wake")
	}
	if _, _, e := q.Settle(r.Waiter, Expired); e == nil {
		t.Fatal("old expiry")
	}
	if q.Register(k, 8) == nil {
		t.Fatal("old key")
	}
	for _, change := range []func(*SingleWait){
		func(x *SingleWait) { x.From.Boot++ }, func(x *SingleWait) { x.To.Node++ }, func(x *SingleWait) { x.Transfer.Serial++ },
		func(x *SingleWait) { x.Registration.Generation++ }, func(x *SingleWait) { x.Registration.Version++ },
		func(x *SingleWait) { x.Registration.Deadline++ }, func(x *SingleWait) { x.Registration.Key.Position += 4 },
	} {
		bad := grant
		change(&bad)
		if b.ImportSingle(d, grant, bad) == nil {
			t.Fatal("changed grant")
		}
		if _, e := a.SealSingle(q, bad); e == nil {
			t.Fatal("changed retry")
		}
	}
	if err = b.ImportSingle(d, grant, rec); err != nil {
		t.Fatal(err)
	}
	if _, e := d.Wake(Op{Epoch: 3, Serial: 4}, k, 8, 1); e == nil {
		t.Fatal("old generation")
	}
	for range 2 {
		if n, e := d.Wake(Op{Epoch: 3, Serial: 4}, k, 9, 1); e != nil || n != 1 {
			t.Fatal(n, e)
		}
		if err = b.ImportSingle(d, grant, rec); err != nil {
			t.Fatal(err)
		}
	}
	if s, _, e := d.Settle(r.Waiter, Expired); e != nil || s != Woken {
		t.Fatal(s, e)
	}
	if n, e := d.Wake(Op{Epoch: 3, Serial: 5}, k, 9, 1); e != nil || n != 0 {
		t.Fatal(n, e)
	}
}

func TestSingleWaitConcurrentFinish(t *testing.T) {
	for i := uint64(1); i <= 50; i++ {
		q, d := NewWordQueues(4), NewWordQueues(4)
		k := Key{2, 0, ref, 4}
		r := testRegistration(k, i)
		grant := SingleWait{Transfer: Op{Epoch: 1, Serial: i}, From: Peer{Node: 1, Boot: 1}, To: Peer{Node: 2, Boot: 2}, Registration: r}
		var a, b SingleCut
		if err := q.Register(k, 8); err != nil {
			t.Fatal(err)
		}
		if _, err := q.Begin(r); err != nil {
			t.Fatal(err)
		}
		if s, err := q.Complete(r, 1); err != nil || s != Waiting {
			t.Fatal(s, err)
		}
		rec, err := a.SealSingle(q, grant)
		if err != nil {
			t.Fatal(err)
		}
		if err = b.ImportSingle(d, grant, rec); err != nil {
			t.Fatal(err)
		}
		start := make(chan struct{})
		expiry := make(chan Outcome, 1)
		count := make(chan uint32, 1)
		op := Op{Epoch: 3, Serial: i}
		go func() {
			<-start
			s, _, e := d.Settle(r.Waiter, Expired)
			if e != nil {
				t.Error(e)
			}
			expiry <- s
		}()
		go func() {
			<-start
			n, e := d.Wake(op, k, 9, 1)
			if e != nil {
				t.Error(e)
			}
			count <- n
		}()
		close(start)
		s, n := <-expiry, <-count
		if !(s == Expired && n == 0 || s == Woken && n == 1) {
			t.Fatalf("outcome=%d wake=%d", s, n)
		}
		if v, _, e := d.Settle(r.Waiter, Pending); e != nil || v != s {
			t.Fatal(v, e)
		}
		if v, e := d.Wake(op, k, 9, 1); e != nil || v != n {
			t.Fatal(v, e)
		}
	}
}

func TestSingleWaitRefusesExtraHistory(t *testing.T) {
	for _, history := range []string{"another waiter", "pending comparison", "prior wake", "completed waiter"} {
		t.Run(history, func(t *testing.T) {
			q := NewWordQueues(4)
			k := Key{2, 0, ref, 4}
			if err := q.Register(k, 8); err != nil {
				t.Fatal(err)
			}
			if history == "prior wake" {
				if n, e := q.Wake(Op{Epoch: 3, Serial: 7}, k, 8, 1); n != 0 || e != nil {
					t.Fatal(n, e)
				}
			}
			enqueue := func(i uint64) Registration {
				r := testRegistration(k, i)
				if _, e := q.Begin(r); e != nil {
					t.Fatal(e)
				}
				if i == 2 && history == "pending comparison" {
					return r
				}
				if s, e := q.Complete(r, 1); e != nil || s != Waiting {
					t.Fatal(s, e)
				}
				return r
			}
			r := enqueue(1)
			if history != "prior wake" {
				second := enqueue(2)
				if history == "completed waiter" {
					if s, _, e := q.Settle(second.Waiter, Expired); e != nil || s != Expired {
						t.Fatal(s, e)
					}
				}
			}
			var receipt SingleCut
			grant := SingleWait{Transfer: Op{Epoch: 1, Serial: 4}, From: Peer{Node: 1, Boot: 1}, To: Peer{Node: 2, Boot: 2}, Registration: r}
			if _, e := receipt.SealSingle(q, grant); e == nil {
				t.Fatal("unsupported source accepted")
			}
			if s, _, e := q.Settle(r.Waiter, Pending); e != nil || s != Waiting {
				t.Fatal(s, e)
			}
		})
	}
}
