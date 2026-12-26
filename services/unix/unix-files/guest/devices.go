package guest

func (t *task) openDevice(p *page, fd, node, flags uint64) uint64 {
	kind := uint64(other)
	var rc uint64
	switch baseNode(node) {
	case devTTY:
		kind = console
		rc = call(p[0], 10, 14, 2, 0, 0, 0)
		if rc > 0 && rc <= 16 {
			id := rc - 1
			node = ptsSlave | id<<24
			rc = call(p[0], 10, 8, id, 1, 0, 0)
		}
	case devConsole, devSerial, devTTYOne:
		kind = console
		rc = call(p[0], 10, 14, (flags>>8)&1, 0, 0, 0)
	case devPtmx:
		rc = call(p[0], 10, 6, 0, 0, 0, 0)
		if rc < 16 {
			node = ptsMaster | rc<<24
			permissions[16+rc] = deviceOwner{mode: ptsMode, uid: p[28], gid: 5}
			kind = console
		}
	case ptsSlave:
		rc = call(p[0], 10, 8, number(node), (flags>>8)&1, 0, 0)
		kind = console
	case devVda:
		if flags&3 != 0 {
			return readOnly
		}
	case devNull, devZero, devRandom, devURandom, devKmsg:
	default:
		return ^uint64(18)
	}
	if int64(rc) < 0 {
		return rc
	}
	return t.install(fd, kind, node, flags, p[21])
}

// The terminal and file services serialize this operation. Revoke all
// existing open descriptions, including aliases held by other sessions.
// /dev/console retains the console writer, as on Linux. A PTY master
// and the slave's close accounting remain live across a virtual hangup.
func (p *page) hangupTerminal() uint64 {
	id := call(p[0], terminal, 16, 0, 0, 0, 0)
	if id == 0 || int64(id) < 0 {
		return id
	}
	if id > 17 {
		return ^uint64(4)
	}
	for j := 1; j < len(objects); j++ {
		o := &objects[j]
		if o.refs == 0 || o.kind != console {
			continue
		}
		node := baseNode(o.inode)
		if id == 1 && (node == devSerial || node == devTTYOne || node == devTTY) ||
			id >= 2 && node == ptsSlave && number(o.inode) == id-2 {
			o.revoked = true
		}
	}
	return 1
}

func (o *description) pty() bool {
	return o.kind == console && (baseNode(o.inode) == ptsMaster || baseNode(o.inode) == ptsSlave)
}
func (o *description) side() uint64 {
	if baseNode(o.inode) == ptsSlave {
		return 1
	}
	return 0
}

// Device node permissions belong to the guest namespace. The character or
// socket endpoint retains responsibility for its own state and transport.
type deviceOwner struct {
	mode, uid, gid uint64
}

var permissions [32]deviceOwner
var logHandle uint64

func deviceMeta(id uint64) *deviceOwner {
	if id >= devNull && id <= devPtmx {
		return &permissions[id-devNull]
	}
	if id == devLog {
		return &permissions[15]
	}
	if baseNode(id) == ptsSlave && number(id) < 16 {
		return &permissions[16+number(id)]
	}
	return nil
}

func (p *page) updateDevice(id, mask uint64) uint64 {
	meta := deviceMeta(id)
	if meta == nil || mask&^7 != 0 {
		return readOnly
	}
	if meta.mode == 0 {
		_, _, meta.mode, _ = spec(baseNode(id))
		if baseNode(id) == ptsSlave {
			meta.mode = 0020620
		}
	}
	if mask&1 != 0 {
		meta.mode = meta.mode&0170000 | p[9]&07777
	}
	if mask&2 != 0 {
		meta.uid = p[11]
	}
	if mask&4 != 0 {
		meta.gid = p[12]
	}
	return 0
}
func (p *page) syslogEndpoint(release uint64) uint64 {
	p.data().text(0, "/dev/log")
	handle := p.socket(21, 8, release, 0, 0)
	if int64(handle) < 0 {
		return handle
	}
	if release != 0 {
		logHandle = 0
		return 0
	}
	if logHandle != handle {
		logHandle = handle
		permissions[15] = deviceOwner{mode: 0140666}
	}
	return devLog
}
