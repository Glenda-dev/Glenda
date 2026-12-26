package guest

import "testing"

func TestBellEligibilityDoesNotSurviveQueueReset(t *testing.T) {
	var m vm
	if m.consumeBells(0, 0) || m.consumeBells(42, 1) || !m.consumeBells(42, 0) || m.consumeBells(42, 0) {
		t.Fatal("root installation")
	}
	d := &m.devices[network]
	d.queues[0].ready = true
	d.queues[1].ready = true
	if m.readyBells() != 0 {
		t.Fatal("driver not started")
	}
	d.status = driverOK
	if m.readyBells() != 12 || m.consumeBells(13, 4) || m.consumeBells(42, 16) {
		t.Fatal("unauthorized source")
	}
	d.status = 0
	if m.readyBells() != 0 {
		t.Fatal("reset did not withdraw readiness")
	}
	d.status = driverOK
	if m.readyBells() != 0 || m.consumeBells(42, 4) {
		t.Fatal("retired notification reached new generation")
	}
	if m.consumeBells(42, 0) || m.fast.root != 42 {
		t.Fatal("duplicate displaced root")
	}
	d2 := &m.devices[block]
	d2.status = driverOK
	d2.queues[0].ready = true
	if m.readyBells() != 2 {
		t.Fatal("unrelated queue lost eligibility")
	}
	m.fast = fastLinks{}
	if !m.consumeBells(43, 0) || m.readyBells() != 14 || m.consumeBells(42, 8) {
		t.Fatal("old root reused")
	}
}

func TestSlowBellDoesNotTruncateRejectedValue(t *testing.T) {
	saved := machine
	defer func() { machine = saved }()
	machine = vm{cpus: 1, ram: 1}
	p := [16]uint64{2, 0, 0xa010050, 4, 1 << 32}
	Dispatch(p[:])
	if p[0] == 0 || machine.devices[block].status != 0 {
		t.Fatal("high bits truncated into a queue action")
	}
}
