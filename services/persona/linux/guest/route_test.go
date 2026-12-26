//go:build glendaguest

package guest

import "testing"

func TestNetlinkPort(t *testing.T) {
	var sender task
	const high = 1 << 32
	if sender.socketPort(16, high|42) != 42 || sender.socketPort(1, high|42) != high|42 {
		t.Fatal("untrusted bit")
	}
	sender.capBound = 1 << 12
	if sender.socketPort(16, 0) != high || sender.socketPort(16, 42) != high|42 {
		t.Fatal("CAP_NET_ADMIN")
	}
	sender.euid = 1000
	if sender.socketPort(16, 0) != 0 {
		t.Fatal("euid")
	}
	sender.euid, sender.capBound = 0, 1<<10
	if sender.socketPort(16, 0) != 0 {
		t.Fatal("dropped capability")
	}
}
