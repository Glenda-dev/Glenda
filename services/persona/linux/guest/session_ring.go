//go:build glendaguest

package guest

// X6 provides the identity and lifetime of an anonymous empty session ring.
// There is no key payload or lookup outside the calling task's session.
// Credential copies inherit the serial across clone and retain it on exec.
const firstSessionRing int32 = 3

var lastSessionRing = firstSessionRing

func (t *task) emptyRing(cmd uint32, arg uint64) int64 {
	if cmd == 1 { // KEYCTL_JOIN_SESSION_KEYRING
		if arg != 0 {
			return -13 // named sessions are outside the environment
		}
		if lastSessionRing == 1<<31-1 {
			return -28
		}
		lastSessionRing++
		t.sessionRing = lastSessionRing
		return int64(lastSessionRing)
	}
	if cmd != 0 && cmd != 3 && cmd != 7 && cmd != 11 {
		return -95
	}
	id := int32(arg)
	serial := t.sessionRing
	if serial == 0 || id != -3 && (id <= 0 || id != serial && id != -serial) {
		return -126 // ENOKEY
	}
	if serial < 0 {
		return -128 // EKEYREVOKED
	}
	switch cmd {
	case 0: // GET_KEYRING_ID
		return int64(serial)
	case 3: // REVOKE affects all holders, including inherited references.
		for i := range tasks {
			if tasks[i].active && tasks[i].sessionRing == serial {
				tasks[i].sessionRing = -serial
			}
		}
	}
	return 0 // CLEAR and READ on an empty ring
}
