package guest

// Only the approved supervisor can construct a hardware handoff. In
// particular none of these fields come from HVC arguments. The state is
// entirely scalar so it can outlive both the Go native stack and the P.
type suspendedRun struct {
	cpu, generation, thread, principal, execution, sequence uint64
}

type hardwareCarrier struct {
	active suspendedRun
	last   uint64
}

func (c *hardwareCarrier) transfer(op uint64, p []uint64) bool {
	t := suspendedRun{p[1], p[2], p[3], p[4], p[5], p[6]}
	if t.generation == 0 || t.thread == 0 || t.thread != t.principal || t.execution == 0 || t.sequence == 0 {
		return false
	}
	for i := 9; i < 16; i++ {
		if p[i] != 0 {
			return false
		}
	}
	switch op {
	case 8:
		if c.active.thread != 0 || t.sequence != c.last+1 || p[7] != 0 || p[8] != 0 {
			return false
		}
		c.active = t
		p[8] = t.sequence
	case 9:
		a := c.active
		if t.cpu != a.cpu || t.generation != a.generation || t.thread != a.thread ||
			t.principal != a.principal || t.execution != a.execution || t.sequence != a.sequence ||
			p[7] == 0 || p[8] != a.sequence {
			return false
		}
		p[8] = 0
		c.last, c.active = t.sequence, suspendedRun{}
	default:
		return false
	}
	return true
}
