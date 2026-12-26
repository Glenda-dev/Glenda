package chimera

import (
	"sync"
	"testing"
)

func TestStopWinsAndCleanupRequiresEvidence(t *testing.T) {
	i, _ := NewPrepared(1, 2, 3)
	operator, _ := i.Grant(1, true, false)
	observer, _ := i.Grant(2, false, false)
	start := Request{Action: Start, Seq: 1, Operation: [16]byte{1}}
	if _, rc := observer.Submit(start); rc != Denied {
		t.Fatal(rc)
	}
	_, edge, _ := observer.Snapshot()
	var wg sync.WaitGroup
	for range 32 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if n, rc := operator.Submit(start); rc != OK || n != 2 {
				t.Error(n, rc)
			}
		}()
	}
	wg.Wait()
	select {
	case <-edge:
	default:
		t.Fatal("missed change")
	}
	if intent, ok := i.TakeIntent(); !ok || intent.Seq != 2 || intent.Action != Start {
		t.Fatal(intent)
	}
	if _, ok := i.TakeIntent(); ok {
		t.Fatal("duplicate dispatch")
	}
	if rc := i.Complete(Progress{Seq: 2, Executed: true}); rc != Busy {
		t.Fatal(rc)
	}
	stop := Request{Action: Stop, Seq: 2, Operation: [16]byte{2}, Code: 9, Force: true}
	if _, rc := operator.Submit(stop); rc != Denied {
		t.Fatal(rc)
	}
	stop.Force = false
	if n, rc := operator.Submit(stop); rc != OK || n != 3 {
		t.Fatal(n, rc)
	}
	if n, rc := operator.Submit(start); rc != OK || n != 2 {
		t.Fatal(n, rc)
	}
	stop.Code = 12
	if _, rc := operator.Submit(stop); rc != Conflict {
		t.Fatal(rc)
	}
	if rc := i.Complete(Progress{Seq: 2, Accepted: true}); rc != Stale {
		t.Fatal(rc)
	}
	if intent, ok := i.TakeIntent(); !ok || intent.Code != 9 {
		t.Fatal(intent)
	}
	if rc := i.Complete(Progress{Seq: 3, AllOffCPU: true}); rc != Busy {
		t.Fatal(rc)
	}
	if rc := i.Complete(Progress{Seq: 3, Failed: true, Remaining: DMA | Devices}); rc != OK {
		t.Fatal(rc)
	}
	s, _, _ := observer.Snapshot()
	if ready, rc := s.Ready(8); !ready || rc != OK || s.Flags != 2 {
		t.Fatal(s, rc)
	}
	if rc := i.Complete(Progress{Seq: 4, Verified: true, AllOffCPU: true, Code: 9}); rc != OK {
		t.Fatal(rc)
	}
	s, _, _ = observer.Snapshot()
	if s.State != Stopped || s.Flags != 1 || s.Code != 9 || s.Blockers != 0 {
		t.Fatal(s)
	}
	if _, rc := i.Grant(3, true, false); rc != Closed {
		t.Fatal(rc)
	}
	if operator.Close() != OK || operator.Close() != Closed {
		t.Fatal("session close")
	}
}

func TestPauseResumeAndFailedStart(t *testing.T) {
	i, _ := NewPrepared(21, 3, 1)
	g, _ := i.Grant(1, true, false)
	for k, a := range []Action{Start, Pause, Resume} {
		seq := uint64(2*k + 1)
		r := Request{Action: a, Seq: seq, Operation: [16]byte{byte(k + 1)}}
		if n, rc := g.Submit(r); n != seq+1 || rc != OK {
			t.Fatal(n, rc)
		}
		if item, ok := i.TakeIntent(); !ok || item.Action != a {
			t.Fatal(item)
		}
		if rc := i.Complete(Progress{Seq: seq + 1, Accepted: true}); rc != Busy {
			t.Fatal(rc)
		}
		if rc := i.Complete(Progress{Seq: seq + 1, Executed: a == Start, AllOffCPU: a == Pause, Failed: a == Resume}); rc != OK {
			t.Fatal(rc)
		}
	}
	if item, ok := i.TakeIntent(); !ok || item.Action != Stop {
		t.Fatal(item)
	}
}
