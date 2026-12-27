//go:build glendaguest

package guest

import (
	"fmt"
	"math/rand"
	"testing"
)

// Preserve the linear policies here as independent oracles and baselines.
// The child and deep-idle conditions apply even outside the provider mask.
func (p *page) linearEligible(mask uint64, exact bool) (uint64, bool) {
	for i := uint64(1); i <= 64; i++ {
		if exact && tasks[i].active && waiting&(1<<(i-1)) == 0 {
			exact = false
		}
		if tasks[i].exiting || (mask&(1<<(i-1)) != 0 && !tasks[i].affinity.empty() &&
			p.chooseCPU(&tasks[i].affinity) == 0) {
			mask &^= uint64(1) << (i - 1)
		}
		if tasks[i].parent != 0 {
			mask &^= uint64(1) << (tasks[i].parent - 1)
		}
	}
	return mask, exact
}

func (p *page) linearPeers(ready uint64) {
	p[322] = 0
	if p[320] < 2 {
		return
	}
	ready &^= p[321]
	remaining := p[320] - 1
	for j := uint64(1); j < 64 && remaining != 0; j++ {
		i := (p[21]+j-1)%64 + 1
		bit := uint64(1) << (i - 1)
		t := &tasks[i]
		if ready&bit == 0 || !t.active || !t.affinity.empty() || t.flushTicket != 0 || !t.peerReady ||
			t.rseq.addr != 0 || t.exiting || t.blocked || t.parent != 0 || t.setTid != 0 ||
			t.waitnr != 0 || t.alarm != 0 {
			continue
		}
		p[322] |= bit
		p.authorizeLocal(i)
		remaining--
	}
}

func isolateSparse(t testing.TB) {
	t.Helper()
	saved, children, waits := tasks, vforkChildren, waiting
	t.Cleanup(func() { tasks, vforkChildren, waiting = saved, children, waits })
	tasks, vforkChildren, waiting = [65]task{}, 0, 0
}

func TestSparseExclusions(t *testing.T) {
	isolateSparse(t)
	var p page
	for _, slot := range []uint64{1, 33, 64} {
		tasks[slot].active = true
		setVforkParent(slot, 2)
	}
	for _, slot := range []uint64{33, 1, 64} {
		if mask, exact := p.eligible(2, true); mask != 0 || exact {
			t.Fatal("eligible vfork parent or deep idle with unreported child")
		}
		clearTask(slot)
		if vforkChildren&(1<<(slot-1)) != 0 {
			t.Fatal("child index survived reuse")
		}
	}
	if mask, exact := p.eligible(2, true); mask != 2 || !exact {
		t.Fatal("parent not released")
	}
	setVforkParent(64, 1)
	setVforkParent(64, 0)
	if mask, _ := p.eligible(1, false); mask != 1 || vforkChildren != 0 {
		t.Fatal("cleared exec link")
	}
}

func TestSparseDifferential(t *testing.T) {
	isolateSparse(t)
	r := rand.New(rand.NewSource(1234))
	for round := 0; round < 128; round++ {
		for i := uint64(1); i <= 64; i++ {
			x := r.Uint64()
			tasks[i] = task{active: x&3 != 0, peerReady: x&4 == 0, started: x&8 == 0,
				exiting: x&0xf0 == 0, blocked: x&0x700 == 0, tgid: 1024 + i}
			if x&0x3800 == 0 {
				setVforkParent(i, 1+r.Uint64()%64)
			} else {
				setVforkParent(i, 0)
			}
			if x&0xc000 == 0 {
				tasks[i].affinity[(x>>16)&3] = 1 << (x >> 18 & 63)
			}
			if x&0xf000000 == 0 {
				tasks[i].flushTicket = i
			}
		}
		waiting = r.Uint64()
		for current := uint64(1); current <= 64; current++ {
			var p page
			p[1] = [...]uint64{62, 183, 243, 258}[round&3]
			p[21], p[320], p[321] = current, [...]uint64{0, 1, 2, 4, 8, 64, 256}[round%7], r.Uint64()
			p[324] = r.Uint64() % 256
			for i := 392; i <= 395; i++ {
				p[i] = r.Uint64()
			}
			mask := [...]uint64{0, ^uint64(0), 1<<63 | 1, 1 << (current - 1), waiting, r.Uint64()}[round%6]
			exact := round&8 != 0
			got, idle := p.eligible(mask, exact)
			want, old := p.linearEligible(mask, exact)
			if got != want || idle != old {
				t.Fatalf("round %d current %d candidate set differs", round, current)
			}
			p[322] = ^uint64(0)
			q := p
			p.offerPeers(mask)
			q.linearPeers(mask)
			if p != q {
				t.Fatalf("round %d current %d offer or local permit differs", round, current)
			}
		}
	}
}

func BenchmarkLinuxSelection(b *testing.B) {
	isolateSparse(b)
	var p page
	p[1], p[21], p[320], p[392] = 62, 64, 8, 255
	for i := 1; i <= 64; i++ {
		tasks[i] = task{active: true, started: true, peerReady: true}
	}
	for _, n := range []int{1, 4, 8, 32, 64} {
		mask := uint64(1)<<n - 1
		for _, linear := range []bool{true, false} {
			name := "bitmap"
			if linear {
				name = "linear"
			}
			b.Run(fmt.Sprintf("%02d/%s", n, name), func(b *testing.B) {
				b.ReportAllocs()
				for j := 0; j < b.N; j++ {
					p[21] = uint64(j&63) + 1
					if linear {
						x, _ := p.linearEligible(mask, false)
						p.linearPeers(x)
					} else {
						x, _ := p.eligible(mask, false)
						p.offerPeers(x)
					}
				}
			})
		}
	}
}
