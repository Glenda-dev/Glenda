package migration

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"slices"
	"strconv"
	"testing"
	"time"
)

// This measurement exercises the service protocol over Portal in one Go
// process. The platform records exact bind and stop operations in memory.
// It does not execute user instructions or measure guest scheduling delays.
type measuredPlatform struct {
	movePlatform
	owner         *measuredPlatform
	joined        [][4]uint64
	stoppedAt     time.Time
	releasedAt    time.Time
	pages         []byte
	read, written int
}

func (p *measuredPlatform) Stop(pid, tid uint64) ([]byte, [3]uint64, error) {
	b, w, err := p.movePlatform.Stop(pid, tid)
	if err == nil {
		p.stoppedAt = time.Now()
		le.PutUint64(b[24:], 0x3800000+tid*4096)
	}
	return b, w, err
}

func (p *measuredPlatform) Bind(pid, va, n, f, off, epoch, alloc, join, mode uint64) error {
	if p.owner != nil {
		return ErrInvalid
	}
	if err := p.movePlatform.Bind(pid, va, n, f, off, epoch, alloc, join, mode); err != nil {
		return err
	}
	p.joined = append(p.joined, [4]uint64{va, n, f, off})
	return nil
}

func (p *measuredPlatform) ready(pid uint64, regions [][4]uint64) bool {
	return pid == 2 && p.owner != nil && p.owner.node == p.node && p.owner.bound.Load() == 3 &&
		slices.Equal(p.owner.joined, regions)
}

func (p *measuredPlatform) Install(pid, tid uint64, data []byte) ([3]uint64, error) {
	if len(data) != 872 || le.Uint64(data[24:]) != 0x3800000+tid*4096 {
		return [3]uint64{}, ErrInvalid
	}
	if p.owner == nil {
		return p.movePlatform.Install(pid, tid, data)
	}
	regs, err := p.Regions(pid)
	if err != nil || !p.ready(pid, regs) || p.node != 2 || p.owner.started.Load() != 1 ||
		p.bound.Load() != 0 || p.installed.Add(1) != 1 || le.Uint64(data[8:]) != 0x1f020 {
		return [3]uint64{}, ErrInvalid
	}
	return [3]uint64{4, 5, 6}, nil
}

func (p *measuredPlatform) Resume(pid, tid, g uint64, w [3]uint64) error {
	if err := p.movePlatform.Resume(pid, tid, g, w); err != nil {
		return err
	}
	p.releasedAt = time.Now()
	return nil
}

func (p *measuredPlatform) currentPage(offset int, va uint64, size int) bool {
	for _, r := range p.joined {
		if offset < int(r[1]) {
			return offset >= 0 && r[0]+uint64(offset) == va && size > 0 && offset+size <= int(r[1])
		}
		offset -= int(r[1])
	}
	return false
}

func (p *measuredPlatform) ReadPage(pid, va uint64, dst []byte) error {
	if pid != 2 || p.node != 1 || p.stopped.Load() != 1 || p.retired.Load() != 0 || p.read+len(dst) > len(p.pages) ||
		!p.currentPage(p.read, va, len(dst)) {
		return ErrInvalid
	}
	p.read += copy(dst, p.pages[p.read:])
	return nil
}

func (p *measuredPlatform) WritePage(pid, va uint64, data []byte) error {
	end := p.written + len(data)
	if pid != 2 || p.node != 2 || p.installed.Load() != 0 || end > len(p.pages) || !p.currentPage(p.written, va, len(data)) {
		return ErrInvalid
	}
	copy(p.pages[p.written:end], data)
	p.written = end
	return nil
}

// The blocked case retains one real successful comparison. Only the queue
// handoff is local to this fixture. No separate waiting-service RPC is timed.
type measuredWait struct {
	src, dst       *WordQueues
	a, b           SingleCut
	grant, receipt SingleWait
	plan           Plan
}

func newMeasuredWait(t *testing.T) *measuredWait {
	t.Helper()
	w := &measuredWait{src: NewWordQueues(4), dst: NewWordQueues(4)}
	r := testRegistration(Key{2, 0, ref, 4}, 1)
	r.Deadline = 0
	w.grant.Registration = r
	if err := w.src.Register(r.Key, r.Version); err != nil {
		t.Fatal(err)
	}
	if _, err := w.src.Begin(r); err != nil {
		t.Fatal(err)
	}
	if got, err := w.src.Complete(r, r.Expected); err != nil || got != Waiting {
		t.Fatal(got, err)
	}
	return w
}

func (w *measuredWait) PrepareMove(_ context.Context, p Plan) error {
	w.grant.Transfer, w.grant.From, w.grant.To, w.plan = p.Operation, p.From, p.To, p
	var err error
	w.receipt, err = w.a.SealSingle(w.src, w.grant)
	return err
}

func (w *measuredWait) CommitMove(_ context.Context, p Plan) error {
	if p != w.plan {
		return ErrInvalid
	}
	return w.b.ImportSingle(w.dst, w.grant, w.receipt)
}

func (w *measuredWait) verify(t *testing.T, plan Plan) {
	t.Helper()
	r := w.grant.Registration
	if plan != w.plan {
		t.Fatal("changed plan")
	}
	op := Op{Epoch: 91, Serial: 3}
	if _, e := w.src.Wake(op, r.Key, r.Version, 1); e == nil {
		t.Fatal("old authority remained live")
	}
	for range 2 {
		if n, e := w.dst.Wake(op, r.Key, r.Version+1, 1); e != nil || n != 1 {
			t.Fatal(n, e)
		}
	}
	if outcome, _, err := w.dst.Settle(r.Waiter, Expired); err != nil || outcome != Woken {
		t.Fatal(outcome, err)
	}
}

type measurement struct {
	Round, Handles, Waits                  int
	Mode                                   string
	TotalNS, StopToReleaseNS, LastLookupNS int64
	Copied, Maps                           int
	Commands, CommandBytes, RecordBytes    uint64
}

const measuredBytes = 2<<20 + 256<<10 + 16<<20

type cohort [2]*measuredPlatform

func measureMove(t *testing.T, sample *measurement, tables [2]*HandleTable, pages []byte) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 12*time.Second)
	defer cancel()
	var nodes, earlier [2]*Move
	var counts [2]MoveCounts
	var platforms cohort
	var wait *measuredWait
	tid := uint64(2)
	if sample.Mode == "reuse" {
		tid++
	}
	for i := range platforms {
		p := &measuredPlatform{movePlatform: movePlatform{node: uint64(i + 1)}}
		platforms[i] = p
		c := MoveConfig{Local: p.node, Platform: p, Profile: [8]uint64{183, 2, 520, 4}, App: [16]byte{1}, Build: digest,
			PID: 2, TID: tid, Point: 0x1f020, Admit: func() bool { return true },
			HandleCut: func(source, target Peer) (Digest, error) {
				if source != (Peer{Node: 1, Boot: 11}) || target != (Peer{Node: 2, Boot: 12}) {
					return Digest{}, ErrInvalid
				}
				return tables[i].Seal(), nil
			},
			Observe: func(report MoveCounts) { counts[i] = report },
		}
		if sample.Mode == "private" {
			c.PrivateMode, p.pages = 1, pages
			if i == 1 {
				p.pages = make([]byte, len(pages))
			}
		} else if sample.Mode == "reuse" {
			p.owner = &measuredPlatform{movePlatform: movePlatform{node: p.node}}
			first := c
			first.TID, first.Platform, first.Observe = 2, p.owner, nil
			var err error
			earlier[i], err = NewMove(first)
			if err != nil {
				t.Fatal(err)
			}
			c.Joined = p.ready
		}
		if sample.Waits == 1 && i == 1 {
			wait = newMeasuredWait(t)
			c.Dependency = wait
		}
		var err error
		nodes[i], err = NewMove(c)
		if err != nil {
			t.Fatal(err)
		}
	}
	run := func(pair [2]*Move) {
		done := make(chan error, 2)
		for _, node := range pair {
			go func() { done <- node.Run(ctx) }()
		}
		for range 2 {
			if err := <-done; err != nil {
				t.Error(err)
				cancel()
			}
		}
		if t.Failed() {
			t.FailNow()
		}
	}
	if sample.Mode == "reuse" {
		connectMoves(t, ctx, earlier[0], earlier[1], nodes)
		run(earlier)
	} else {
		connectMoves(t, ctx, nodes[0], nodes[1])
	}
	start := time.Now()
	run(nodes)
	sample.TotalNS = time.Since(start).Nanoseconds()
	a, b := platforms[0], platforms[1]
	sample.StopToReleaseNS = b.releasedAt.Sub(a.stoppedAt).Nanoseconds()
	if wait != nil {
		wait.verify(t, nodes[0].session.Load().planView())
	}
	last := tables[1]
	lookup := time.Now()
	binding, err := last.Resolve(last.scope.Actor, last.scope.Partition, uint64(sample.Handles-1)<<32|42, 1)
	sample.LastLookupNS = time.Since(lookup).Nanoseconds()
	if err != nil || binding.BranchGen != 2 {
		t.Fatal("lost last handle", err)
	}
	for _, c := range counts {
		sample.Commands += c.Commands
		sample.CommandBytes += c.CommandBytes
		sample.RecordBytes += c.RecordBytes
	}
	sample.Copied, sample.Maps = a.read, len(a.joined)
	wantMaps, wantCopy, wantRecords := 3, 0, 1056+136*3
	if sample.Mode == "private" {
		wantCopy = measuredBytes
		for _, r := range a.joined {
			wantRecords += int(r[1]) + fragmentHeader*((int(r[1])+fragmentBytes-1)/fragmentBytes)
		}
	} else if sample.Mode == "reuse" {
		wantMaps, wantRecords = 0, 1056
	}
	if sample.StopToReleaseNS <= 0 || sample.StopToReleaseNS > sample.TotalNS || sample.Commands == 0 ||
		sample.Copied != wantCopy || b.written != wantCopy || !bytes.Equal(a.pages, b.pages) || sample.Maps != wantMaps || !slices.Equal(a.joined, b.joined) ||
		a.retired.Load() != 1 || b.started.Load() != 1 || sample.RecordBytes != uint64(wantRecords) {
		t.Fatalf("unexpected movement %+v", *sample)
	}
}

// One round is also a correctness test. An explicit output path enables
// additional balanced rounds with a separate row for every observation.
func TestMeasuredMovement(t *testing.T) {
	rounds := 1
	var out *json.Encoder
	if path := os.Getenv("GLENDA_MOVE_SAMPLES"); path != "" {
		var err error
		rounds, err = strconv.Atoi(os.Getenv("GLENDA_MOVE_ROUNDS"))
		if err != nil || rounds < 1 || rounds > 10000 {
			t.Fatal("invalid sample count")
		}
		f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() {
			if err := f.Close(); err != nil {
				t.Error(err)
			}
		})
		out = json.NewEncoder(f)
	}
	pages := make([]byte, measuredBytes)
	for i := range pages {
		pages[i] = byte(i%251 + 1)
	}
	handles := []int{1, 100000}
	catalogs := map[int][2]*HandleTable{}
	for _, n := range handles {
		scope, b := fixtureHandles()
		numbers := make([]uint64, n)
		for i := range numbers {
			numbers[i] = uint64(i)<<32 | 42
		}
		var tables [2]*HandleTable
		for i := range tables {
			var err error
			tables[i], err = NewHandleTable(scope, []HandleGroup{{numbers, b}})
			if err != nil {
				t.Fatal(err)
			}
		}
		if tables[0].Seal() != tables[1].Seal() {
			t.Fatal("different grants")
		}
		catalogs[n] = tables
	}
	for round := range rounds {
		for index := range 4 {
			label := (index + round) % 4
			n, waiting := handles[label%2], label/2
			modes := []string{"first", "reuse", "private"}
			if (round+label)%2 != 0 {
				modes = []string{"private", "first", "reuse"}
			}
			for _, mode := range modes {
				s := measurement{Round: round, Handles: n, Waits: waiting, Mode: mode}
				ok := t.Run(mode, func(t *testing.T) {
					measureMove(t, &s, catalogs[n], pages)
				})
				if !ok {
					t.FailNow()
				}
				if out != nil {
					if err := out.Encode(s); err != nil {
						t.Fatal(err)
					}
				}
			}
		}
	}
}
