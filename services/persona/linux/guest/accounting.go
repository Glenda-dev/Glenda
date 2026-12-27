//go:build glendaguest

package guest

// SMP workers supply the measured user and local kernel intervals for the
// returning slot. Waiting for the shared service page is never user time.
type cpuTime struct{ user, system uint64 }
type accounting struct{ thread, group, children cpuTime }

var runningSince uint64
var running bool

func (p *page) timedEntry(op uint64) uint64 {
	t := &tasks[p[21]]
	leader := t.shared()
	start := p.now()
	charge := running
	elapsed := start - runningSince
	local := uint64(0)
	p[471], p[472], p[474], p[475] = 0, 0, 0, 0
	if p.parallelActive() {
		charge = p[323] != 0
		elapsed = p[323] - 1
		local = p[327]
		p[322], p[325], p[326], p[470] = 0, 0, 0, 0
	}
	if charge {
		t.usage.thread.user += elapsed
		leader.usage.group.user += elapsed
		t.usage.thread.system += local
		leader.usage.group.system += local
	}
	p.checkCycle()
	rc := p.enter(op)
	if p[483] != 0 {
		// Settle the real syscall, blocked PC/wait record, fault or exit
		// first. The next resume must run through schedule (signals and
		// rseq included), even for a task previously eligible as a peer.
		t.peerReady = false
		if rc == 0 {
			rc = 2
		}
	}
	// A completed syscall retains its result even if the old CPU has
	// become ineligible or the grant ran out of credit at the trap.
	if rc == 0 && p.parallelActive() && p[326] == 0 &&
		(!tasks[p[21]].affinity.allows(p[324]) || p[397] != 0 && op == 2) {
		rc = p.schedule()
	}
	if rc == 0 && p.parallelActive() {
		p.authorizeLocal(p[21])
	}
	end := p.now()
	if charge || op == 2 || op == 4 {
		leader.usage.group.system += end - start
		if t.active {
			t.usage.thread.system += end - start
		}
	}
	if p[488] != 0 {
		p.settleFutex()
	}
	running = rc == 0
	runningSince = end
	return rc
}

func (t *task) totalTime() cpuTime {
	return cpuTime{t.usage.group.user + t.usage.children.user, t.usage.group.system + t.usage.children.system}
}

func (p *page) putUsage(dest uint64, cpu cpuTime) int64 {
	// LP64 struct rusage. Resource counters without per-process
	// attribution (RSS, storage I/O, faults, etc.) remain zero.
	p.zero(144)
	p.set(0, cpu.user/1000000000)
	p.set(8, cpu.user%1000000000/1000)
	p.set(16, cpu.system/1000000000)
	p.set(24, cpu.system%1000000000/1000)
	return p.copyout(dest, 0, 144)
}

func (p *page) rusage(t *task, who, dest uint64) int64 {
	switch int32(who) {
	case -1:
		return p.putUsage(dest, t.shared().usage.children)
	case 0:
		return p.putUsage(dest, t.shared().usage.group)
	case 1:
		return p.putUsage(dest, t.usage.thread)
	}
	return -22
}

func (p *page) times(t *task, dest uint64) int64 {
	const tick = 10000000 // AT_CLKTCK = 100
	a := &t.shared().usage
	if dest != 0 {
		p.set(0, a.group.user/tick)
		p.set(8, a.group.system/tick)
		p.set(16, a.children.user/tick)
		p.set(24, a.children.system/tick)
		if p.copyout(dest, 0, 32) < 0 {
			return -14
		}
	}
	return int64(p.now() / tick)
}
