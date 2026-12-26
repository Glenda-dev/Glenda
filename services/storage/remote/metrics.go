package remote

import (
	"context"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"glenda/services/management/control"
	"glenda/services/network/portal"
)

// Sample measures a local call including transport, staging and CHECK.
// Copied counts bytes staged by the mode-1 Portal transfer, once per payload,
// not hardware DMA traffic or all copies inside TLS and device drivers.
type Sample struct {
	Peer                      portal.Peer
	SID, Generation           uint64
	Op                        portal.Op
	Kind                      uint16
	Method, Reason            uint32
	Mode                      uint16
	Useful, Copied, ElapsedNS uint64
	Error                     string
}
type Series struct{ Count, P50NS, P99NS uint64 }
type Measurements struct {
	Control, Block                                                                                Series
	Useful, Copied, Peak, Failures, ElapsedNS, PauseNS, ReviewNS, Saves, Syncs, Services, Dropped uint64
	BytesPerSecond                                                                                float64
	Samples                                                                                       []Sample
}
type meter struct {
	mu                                             sync.Mutex
	trace                                          []Sample
	active, peak, dropped                          uint64
	elapsed, pause, review, saves, syncs, services atomic.Uint64
}

func (m *meter) begin() time.Time {
	m.mu.Lock()
	m.active++
	m.peak = max(m.active, m.peak)
	m.mu.Unlock()
	return time.Now()
}
func (m *meter) record(t time.Time, s Sample, err error) {
	s.ElapsedNS = uint64(time.Since(t))
	if err != nil {
		s.Error = err.Error()
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	m.active--
	if len(m.trace) >= 4096 {
		m.dropped++
		return
	}
	m.trace = append(m.trace, s)
}

func series(ns []uint64) Series {
	n := len(ns)
	if n == 0 {
		return Series{}
	}
	slices.Sort(ns)
	return Series{uint64(n), ns[(n*50-1)/100], ns[(n*99-1)/100]}
}

func (x *Exercise) Measurements() Measurements {
	m := &x.ep.meter
	m.mu.Lock()
	out := Measurements{Samples: slices.Clone(m.trace), Peak: m.peak, Dropped: m.dropped}
	m.mu.Unlock()
	out.ElapsedNS = m.elapsed.Load()
	out.PauseNS = m.pause.Load()
	out.ReviewNS = m.review.Load()
	out.Saves = m.saves.Load()
	out.Syncs = m.syncs.Load()
	out.Services = m.services.Load()
	var cmds, blocks []uint64
	var blockNS uint64
	for _, s := range out.Samples {
		if s.Error != "" {
			out.Failures++
		}
		out.Copied += s.Copied
		if s.Kind == portal.Control {
			cmds = append(cmds, s.ElapsedNS)
		} else {
			blocks = append(blocks, s.ElapsedNS)
			if s.Error == "" && s.Useful != 0 {
				out.Useful += s.Useful
				blockNS += s.ElapsedNS
			}
		}
	}
	out.Control = series(cmds)
	out.Block = series(blocks)
	if blockNS > 0 {
		out.BytesPerSecond = float64(out.Useful) * 1e9 / float64(blockNS)
	}
	return out
}
func (x *Exercise) report() {
	s := x.Measurements()
	x.logf("GLENDA:COST node=%d control=%d p50_ns=%d p99_ns=%d block=%d block_p50_ns=%d block_p99_ns=%d useful=%d staged=%d Bps=%d peak=%d nonzero=%d elapsed_ns=%d pause_ns=%d review_ns=%d services=%d saves=%d syncs=%d dropped=%d", x.self, s.Control.Count, s.Control.P50NS, s.Control.P99NS, s.Block.Count, s.Block.P50NS, s.Block.P99NS, s.Useful, s.Copied, uint64(s.BytesPerSecond), s.Peak, s.Failures, s.ElapsedNS, s.PauseNS, s.ReviewNS, s.Services, s.Saves, s.Syncs, s.Dropped)
}

func (x *Exercise) command(ctx context.Context, to uint64, q control.Request) (b []byte, err error) {
	m := &x.ep.meter
	t := m.begin()
	s := Sample{Peer: portal.Peer(x.peers[to]), Generation: q.Expected, Op: portal.Op(q.Op), Kind: portal.Control, Method: q.Method}
	b, err = x.node().Control(ctx, to, q)
	if q.Method == 21 {
		s.Mode = 1
		s.Copied = q.Bytes
	}
	if q.Method != 42 && err == nil {
		if state, e := control.ParseState(b); e == nil {
			s.Reason = state.Reason
		}
	}
	m.record(t, s, err)
	return b, err
}
