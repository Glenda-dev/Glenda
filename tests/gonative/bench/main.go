//go:build glendasmp

// Fixed-work CPU and in-memory request processing on the same pinned Ms.
package main

import (
	"encoding/json"
	"runtime"
	"strconv"
	"time"
)

const (
	cpuJobs    = 128
	requests   = 1024
	iterations = 1 << 16
)

type query struct {
	ID     int    `json:"id"`
	Item   string `json:"item"`
	Cost   int    `json:"cost"`
	Qty    int    `json:"qty"`
	Member bool   `json:"member"`
}

type answer struct {
	ID    int    `json:"id"`
	Item  string `json:"item"`
	Total int    `json:"total"`
}

type response struct {
	id   int
	data []byte
}
type sample struct {
	tid, ready, begin, end, items, sum, bytes uint64
}
type phase struct {
	rows                                          []sample
	ready, gate, done                             chan struct{}
	start, stop, collections, pause, alloc, timer uint64
}

func makePhase(n int) *phase {
	return &phase{rows: make([]sample, n), ready: make(chan struct{}, n), gate: make(chan struct{}), done: make(chan struct{}, n)}
}
func now() uint64 {
	n, ok := runtime.GlendaMonotonic()
	if !ok || n == 0 {
		panic("missing clock")
	}
	return n
}
func dec(x uint64) string { return strconv.FormatUint(x, 10) }

//go:noinline
func calculate(job int) uint64 {
	x := uint32(job + 1)
	for k := uint32(0); k < iterations; k++ {
		x = 1664525*x + 1013904223 + k
	}
	return uint64(x)
}

func serve(src []byte) (response, uint64) {
	var q query
	if err := json.Unmarshal(src, &q); err != nil {
		panic(err)
	}
	total := q.Cost * q.Qty
	if q.Member {
		total -= total / 10
	}
	data, err := json.Marshal(answer{q.ID, q.Item, total})
	if err != nil {
		panic(err)
	}
	return response{q.ID, data}, uint64(total)
}

// Construct the oracle independently of the JSON decoder and encoder.
// Both input and expected output are prepared outside the measured window.
func transaction(id int) ([]byte, string) {
	key := strconv.Itoa(id)
	item := "sku-" + strconv.Itoa(id%37)
	price, qty := 199+id%997, 1+id%7
	member := id%3 == 0
	prefix := "{\"id\":" + key + ",\"item\":\"" + item + "\""
	raw := prefix + ",\"cost\":" + strconv.Itoa(price) + ",\"qty\":" + strconv.Itoa(qty) + ",\"member\":" + strconv.FormatBool(member) + "}"
	total := price * qty
	if member {
		total = (total*9 + 9) / 10
	}
	return []byte(raw), prefix + ",\"total\":" + strconv.Itoa(total) + "}"
}

func (p *phase) enter(slot int) *sample {
	r := &p.rows[slot]
	r.tid = runtime.GlendaThread()
	r.ready = now()
	p.ready <- struct{}{}
	<-p.gate
	r.begin = now()
	return r
}
func (p *phase) leave(r *sample) {
	r.end = now()
	if r.tid == 0 || r.tid != runtime.GlendaThread() {
		panic("carrier changed")
	}
	p.done <- struct{}{}
}

func worker(slot, n int, cpu, service *phase, in <-chan []byte, out chan<- response) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	// Prime reflection metadata and worker stacks before either measurement.
	raw, want := transaction(slot)
	warm, _ := serve(raw)
	if string(warm.data) != want {
		panic("warmup")
	}
	r := cpu.enter(slot)
	var sum, count uint64
	for i := slot; i < cpuJobs; i += n {
		sum += calculate(i)
		count++
	}
	r.sum, r.items = sum, count
	cpu.leave(r)

	r = service.enter(slot)
	for i := slot; i < requests; i += n {
		reply, total := serve(<-in)
		if reply.id != i {
			panic("request order")
		}
		out <- reply
		r.items++
		r.bytes += uint64(len(reply.data))
		r.sum += total
		if slot == 0 && i == requests/2 {
			start := now()
			timer := time.NewTimer(time.Millisecond)
			runtime.GC()
			<-timer.C
			service.timer = now() - start
			if service.timer < 1_000_000 {
				panic("early timer")
			}
		}
	}
	service.leave(r)
}

func (p *phase) measure(dispatch func()) {
	for range p.rows {
		<-p.ready
	}
	var before, after runtime.MemStats
	runtime.GC()
	runtime.ReadMemStats(&before)
	p.start = now()
	close(p.gate)
	if dispatch != nil {
		dispatch()
		p.stop = now()
	}
	for range p.rows {
		<-p.done
	}
	for _, r := range p.rows {
		if r.end > p.stop {
			p.stop = r.end
		}
	}
	runtime.ReadMemStats(&after)
	p.collections = uint64(after.NumGC - before.NumGC)
	p.pause = after.PauseTotalNs - before.PauseTotalNs
	p.alloc = after.TotalAlloc - before.TotalAlloc
}

func (p *phase) report(name string) {
	var jobs, sum, size uint64
	for i, r := range p.rows {
		jobs += r.items
		sum += r.sum
		size += r.bytes
		print("GO_PART phase=" + name + " slot=" + strconv.Itoa(i) + " tid=" + dec(r.tid) + " ready=" + dec(r.ready) + " begin=" + dec(r.begin) + " end=" + dec(r.end) + " items=" + dec(r.items) + " sum=" + dec(r.sum) + " bytes=" + dec(r.bytes) + "\n")
	}
	print("GO_BENCH phase=" + name + " workers=" + strconv.Itoa(len(p.rows)) + " items=" + dec(jobs) + " gate=" + dec(p.start) + " stop=" + dec(p.stop) + " sum=" + dec(sum) + " bytes=" + dec(size) + " gc=" + dec(p.collections) + " pause=" + dec(p.pause) + " alloc=" + dec(p.alloc) + " timer=" + dec(p.timer) + "\n")
}

func main() {
	n := runtime.NumCPU()
	if n != 1 && n != 2 && n != 4 && n != 8 || runtime.GOMAXPROCS(0) != n {
		panic("benchmark topology")
	}
	cpu, service := makePhase(n), makePhase(n)
	raw := make([][]byte, requests)
	want := make([]string, requests)
	seen := make([]bool, requests)
	for i := range raw {
		raw[i], want[i] = transaction(i)
	}
	inbox := make([]chan []byte, n)
	out := make(chan response, 32)
	for i := range inbox {
		inbox[i] = make(chan []byte, 8)
		go worker(i, n, cpu, service, inbox[i], out)
	}
	cpu.measure(nil)
	service.measure(func() {
		sent := 0
		for received := 0; received < requests; {
			var dest chan []byte
			var request []byte
			if sent < requests {
				dest = inbox[sent%n]
				request = raw[sent]
			}
			select {
			case dest <- request:
				sent++
			case reply := <-out:
				if reply.id < 0 || reply.id >= sent || seen[reply.id] || string(reply.data) != want[reply.id] {
					panic("bad response")
				}
				seen[reply.id] = true
				received++
			}
		}
	})
	if service.collections == 0 || service.timer == 0 {
		panic("missing service progress")
	}
	cpu.report("cpu")
	service.report("json")
}
