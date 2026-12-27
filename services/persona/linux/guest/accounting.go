//go:build glendaguest

package guest

// The dispatch CPU serializes service time. Parallel returns report each
// thread separately and exclude the wait for peers. Time inside a trap includes
// nested service calls. Scheduler idle intervals have no owner.
type cpuTime struct{ user, system uint64 }
type accounting struct{ thread, group, children cpuTime }

var runningSince uint64
var running bool

func (p *page) timedEntry(op uint64) uint64 {
	t := &tasks[p[21]]
	leader := t.shared()
	start := p.now()
	if p[320] != 0 {
		p[321] = 0
		if !p.collectPeers() {
			return ^uint64(4)
		}
	}
	charge := running
	if charge {
		elapsed := start - runningSince
		if p[320] != 0 && p[323] != 0 {
			elapsed = p[323] - 1
			p[323] = 0
		}
		t.usage.thread.user += elapsed
		leader.usage.group.user += elapsed
	}
	rc := p.enter(op)
	end := p.now()
	if charge || op == 2 || op == 4 {
		leader.usage.group.system += end - start
		if t.active {
			t.usage.thread.system += end - start
		}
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
