//go:build glendasmp

// Two locked goroutines must keep distinct native threads across a
// computation, channel rendezvous, forced collections and timer parking.
package main

import (
	"runtime"
	"strconv"
	"sync/atomic"
	"time"
)

var work atomic.Uint32
var keep [2][64][]byte

type run struct {
	tid, ready, begin, end uint64
	digest                 uint32
}

func now() uint64 {
	t, ok := runtime.GlendaMonotonic()
	if !ok || t == 0 {
		panic("missing monotonic timestamp")
	}
	return t
}

// Bounded and independent. Even with one physical CPU and cooperative
// preemption, no worker can spin waiting for a suspended peer.
//
//go:noinline
func compute(x uint32) uint32 {
	for i := uint32(0); i < 1<<24; i++ {
		x = 1664525*x + 1013904223 + i
	}
	return x
}

func worker(i int, r *run, arrived chan<- struct{}, gate <-chan struct{}, computed chan<- struct{}, turn, next chan struct{}, done chan<- bool) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	r.tid = runtime.GlendaThread()
	r.ready = now()
	arrived <- struct{}{}
	<-gate
	begin := now()
	digest := compute(uint32(i + 1))
	end := now()
	if runtime.GlendaThread() != r.tid {
		panic("carrier changed")
	}
	r.begin, r.end, r.digest = begin, end, digest
	computed <- struct{}{}
	for n := 0; n < 4; n++ {
		<-turn
		for j := 0; j < 1024; j++ {
			p := make([]byte, 128+j%64)
			p[0] = byte(j)
			keep[i][j%64] = p
			work.Add(1)
		}
		if i == 0 {
			runtime.GC()
		}
		if i == 1 && n == 1 {
			start := time.Now()
			time.Sleep(time.Millisecond)
			if time.Since(start) < time.Millisecond {
				panic("early wake")
			}
		}
		if i == 0 || n != 3 {
			next <- struct{}{}
		}
	}
	done <- r.tid == runtime.GlendaThread() && keep[i][63][0] == 255
}

func decimal(x uint64) string { return strconv.FormatUint(x, 10) }

func main() {
	// Only this two-worker probe requests two Ps. Record the scheduler
	// default before applying the override, even for a uniprocessor guest.
	ncpu, initial := runtime.NumCPU(), runtime.GOMAXPROCS(2)
	if ncpu < 1 || ncpu > 256 || initial < 1 || runtime.GOMAXPROCS(0) != 2 {
		panic("expected two Ps")
	}
	var runs [2]run
	arrived, computed := make(chan struct{}, 2), make(chan struct{}, 2)
	gate := make(chan struct{})
	a, b := make(chan struct{}), make(chan struct{})
	done := make(chan bool, 2)
	go worker(0, &runs[0], arrived, gate, computed, a, b, done)
	go worker(1, &runs[1], arrived, gate, computed, b, a, done)
	<-arrived
	<-arrived
	released := now()
	close(gate)
	<-computed
	<-computed
	for i, r := range runs {
		if r.tid == 0 || r.ready > released || released > r.begin || r.begin >= r.end || r.digest != [2]uint32{2290089985, 1283457026}[i] {
			panic("compute evidence")
		}
	}
	if runs[0].tid == runs[1].tid {
		panic("shared carrier")
	}
	a <- struct{}{}
	if !<-done || !<-done || work.Load() != 8192 {
		panic("carrier progress")
	}
	print("GO_CPU ncpu=" + decimal(uint64(ncpu)) + " initial=" + decimal(uint64(initial)) + "\n")
	for i, r := range runs {
		print("GO_RUN slot=" + decimal(uint64(i)) + " tid=" + decimal(r.tid) + " ready=" + decimal(r.ready) + " gate=" + decimal(released) + " begin=" + decimal(r.begin) + " end=" + decimal(r.end) + " digest=" + decimal(uint64(r.digest)) + "\n")
	}
	print("GO_SMP p=2 first=" + decimal(runs[0].tid) + " second=" + decimal(runs[1].tid) + " work=" + decimal(uint64(work.Load())) + " gc=4 timer=1\n")
}
