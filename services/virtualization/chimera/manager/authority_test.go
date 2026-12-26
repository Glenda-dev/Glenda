package manager

import "testing"

func TestScopeMethods(t *testing.T) {
	for _, x := range []struct {
		s    Scope
		p    Protocol
		mask uint64
	}{
		{ManagerAudit, 1, 21}, {ManagerLaunch, 1, 23}, {ManagerManage, 1, 31},
		{GuestObserver, 2, 97}, {GuestOperator, 2, 127}, {AccessTerminal, 3, 5},
		{AccessTunnel, 3, 6}, {StreamReader, 4, 9}, {StreamDuplex, 4, 15},
		{FileLookup, 5, 1}, {FileReadOnly, 6, 3}, {AgentExecute, 7, 3},
	} {
		k := Key{2, 4}
		a := Authority{key: k}
		h, _ := a.add(client{owner: 99, branch: Branch{11, 2, x.s}, active: true})
		for p := Protocol(0); p <= 8; p++ {
			for m := uint64(0); m <= 65; m++ {
				allowed := p == x.p && m > 0 && (1<<(m-1))&x.mask != 0
				if (a.Check(k, 99, h, p, m) == 0) != allowed {
					t.Fatalf("scope %d protocol %d method %d", x.s, p, m)
				}
			}
		}
	}
}
func TestScopesAndRevocation(t *testing.T) {
	k := Key{2, 4}
	var a Authority
	if _, rc := a.install(Key{}, 9, Branch{1, 1, AgentExecute}); rc != Stale {
		t.Fatal(rc)
	}
	if a.activate(k) != 0 {
		t.Fatal("key")
	}
	for _, s := range []Scope{0, StreamReader, StreamDuplex, FileReadOnly, 13} {
		if _, rc := a.install(k, 9, Branch{1, 1, s}); rc != Denied {
			t.Fatal(rc)
		}
	}
	h, rc := a.install(k, 9, Branch{1, 1, FileLookup})
	if rc != 0 {
		t.Fatal(rc)
	}
	if _, rc := a.install(k, 9, Branch{1, 2, AgentExecute}); rc != Busy {
		t.Fatal(rc)
	}
	if a.Check(Key{2, 5}, 9, h, 5, 1) != Stale || a.Check(k, 8, h, 5, 1) != Denied {
		t.Fatal("identity")
	}
	for token := uint64(2); token <= 3; token++ {
		c, rc := a.prepare(k, 9, h, 5, 1, token)
		if rc != 0 || a.Check(k, 9, c, 6, 1) != Denied {
			t.Fatal(c, rc)
		}
		if _, rc := a.prepare(k, 9, h, 5, 1, token); rc != Stale {
			t.Fatal(rc)
		}
		if token == 2 && (a.confirm(k, 9, c) != 0 || a.confirm(k, 9, c) != Stale || a.Check(k, 9, c, 6, 1) != 0) {
			t.Fatal("delivery")
		}
	}
	if a.revoke(k, 9, h) != 0 || a.confirm(k, 9, 3) != Closed || a.Check(k, 9, 2, 6, 1) != Closed {
		t.Fatal("descendants")
	}
	if _, rc := a.install(k, 9, Branch{1, 1, FileLookup}); rc != Stale {
		t.Fatal(rc)
	}
	for i := uint64(4); i <= 32; i++ {
		if _, rc := a.install(k, 9, Branch{i, 1, AgentExecute}); rc != 0 {
			t.Fatal(rc)
		}
	}
	if _, rc := a.install(k, 9, Branch{100, 1, AgentExecute}); rc != NoResource {
		t.Fatal(rc)
	}
	a.seal()
	if a.Check(k, 9, 32, 7, 1) != Closed {
		t.Fatal("shutdown")
	}
}
