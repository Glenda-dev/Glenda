//go:build !glendaguest

package guest

import (
	"testing"

	tty "glenda/services/unix/unix-terminal/guest"
)

func TestRevokeControllingTerminal(t *testing.T) {
	oldGate, oldUART := HostGate, tty.HostGate
	tty.Reset()
	t.Cleanup(func() { HostGate = oldGate; tty.HostGate = oldUART; tty.Reset() })
	var p page
	p[3], p[21], p[22], p[24], p[25] = 8192, 2, 22, 22, 22
	var loan [8192]byte
	tty.HostGate = func(_, h, op, a, b, c, d uint64) uint64 {
		if h != 7 || op != 2 {
			t.Fatal("unexpected uart call", h, op)
		}
		return ^uint64(10)
	}
	HostGate = func(_, h, op, a, b, c, d uint64) uint64 {
		if h != terminal {
			t.Fatal("unexpected call", h, op)
		}
		q := [512]uint64(p)
		q[4], q[5], q[6], q[7] = a, b, c, d
		return tty.Call(op, &q, loan[:])
	}
	var table task
	edges, names, device := edgeSets, openNames, permissions[16]
	t.Cleanup(func() { edgeSets, openNames, permissions[16] = edges, names, device })
	var saved [8]description
	copy(saved[:], objects[1:9])
	clear(objects[1:9])
	t.Cleanup(func() { copy(objects[1:9], saved[:]) })
	open := func(fd, node uint64) *description {
		if r := table.openDevice(&p, fd, node, 2); r != fd {
			t.Fatalf("open %d: %d", node, int64(r))
		}
		return &objects[table.files[fd].index]
	}
	if p.hangupTerminal() != 0 {
		t.Fatal("missing controlling terminal")
	}
	serial := open(0, devSerial)
	alias := open(1, devTTY)
	system := open(2, devConsole)
	master := open(3, devPtmx)
	if master.ioctl(&p, 0x40045431, 4) != 0 {
		t.Fatal("unlock")
	}
	slave := open(4, ptsSlave)
	p[25] = 23
	if p.hangupTerminal() != 0 || serial.revoked {
		t.Fatal("foreign session")
	}
	p[25] = 22
	if p.hangupTerminal() != 1 || !serial.revoked || !alias.revoked || system.revoked || master.revoked || slave.revoked {
		t.Fatal("uart scope")
	}
	if alias.transfer(&p, 3, 1, 0, 0) != 0 || int64(serial.transfer(&p, 4, 1, 0, 0)) != -5 || int64(alias.ioctl(&p, 0x5401, 36)) != -5 || alias.level(&p, 5, 2) != 0x1d {
		t.Fatal("hung tty")
	}
	if slave.ioctl(&p, 0x540e, 0) != 0 || p.hangupTerminal() != 1 || !slave.revoked || master.revoked {
		t.Fatal("pty scope")
	}
	if table.close(&p, 4) != 0 {
		t.Fatal("close revoked slave")
	}
	if fresh := open(5, ptsSlave); fresh.revoked || fresh.ioctl(&p, 0x5429, 4) != 0 {
		t.Fatal("reopened slave")
	}
	if p.hangupTerminal() != 1 || p.hangupTerminal() != 0 {
		t.Fatal("detach once")
	}
}
