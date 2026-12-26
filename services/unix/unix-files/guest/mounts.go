package guest

// Bootstrap mounts are live from the first namespace lookup. Mount updates
// are restricted to the root user and the volumes provided by this service.
var unmounted uint64
var mountFlags [mountCount]uint64

var tmpMounted bool

func (p *page) mounted(i uint64) bool {
	if i == lockMount {
		return p.ram().node(lockRoot) != nil
	}
	return unmounted&(1<<i) == 0 && (i < 5 || p.ram() != nil) && (i != 7 || tmpMounted)
}
func (p *page) mount(op, targetLen, typeLen, flags uint64) uint64 {
	if p[28] != 0 {
		return ^uint64(0)
	}
	if targetLen >= 4096 || typeLen > 64 {
		return invalid
	}
	b := p.data()
	if op == 40 && flags&4096 != 0 {
		// A non-recursive bind inherits mount options from its source.
		// Recursive, propagation, move and bind-remount are distinct operations.
		if flags&(32|8192|16384|0x1e0000) != 0 || !b.matches(targetLen, targetLen+typeLen, "/") {
			return ^uint64(94)
		}
		return p.bindRoot(targetLen)
	}
	for i := uint64(0); i < mountCount; i++ {
		path, kind, _, node := mountPoint(i)
		if !b.matches(0, targetLen, path) {
			continue
		}
		if op == 39 {
			if flags&^11 != 0 {
				return invalid
			}
			if !p.mounted(i) {
				return invalid
			}
			if i == 0 || i == runMount && p.mounted(lockMount) || i == 3 && (p.mounted(4) || p.mounted(6)) {
				return busy
			}
			for j := 1; j < len(opening); j++ {
				if opening[j].id != 0 && p.inVolume(opening[j].node, node) {
					return busy
				}
			}
			for j := 1; j < len(objects); j++ {
				o := &objects[j]
				if o.refs > 0 && o.pathNode != 0 && p.inVolume(o.pathNode, node) {
					return busy
				}
				if o.refs > 0 && o.kind != socketKind && o.kind != pipe && p.inVolume(o.inode, node) {
					return busy
				}
			}
			for j := 1; j < len(tasks); j++ {
				if p.inVolume(tasks[j].cwd, node) {
					return busy
				}
			}
			if i >= 5 {
				p.ram().discard(node)
			}
			unmounted |= 1 << i
			return 0
		}
		if op != 40 {
			return invalid
		}
		if flags&^0x1fffff != 0 || flags&(4096|8192) != 0 {
			return ^uint64(94)
		}
		if flags&32 == 0 && !b.matches(targetLen, targetLen+typeLen, kind) {
			return ^uint64(18)
		}
		if i >= 5 && p.ram() == nil {
			return noSpace
		}
		if flags&32 != 0 && !p.mounted(i) {
			return invalid
		}
		if flags&32 == 0 && p.mounted(i) {
			return busy
		}
		if i == lockMount && flags&32 == 0 {
			if !p.mounted(runMount) {
				return noEntry
			}
			if rc := p.ram().mountLock(b, p[19]); rc != 0 {
				return rc
			}
		}
		if i == 7 {
			tmpMounted = true
		}
		mountFlags[i] = flags & 15
		unmounted &^= 1 << i
		return 0
	}
	if op == 39 && linkMount.target != 0 {
		return p.unbindRoot(targetLen)
	}
	return ^uint64(18)
}
func (p *page) inVolume(id, node uint64) bool {
	if id == 0 {
		return false
	}
	if id >= ramBase {
		return p.ram().volume(id) == node
	}
	base := baseNode(id)
	if base == node {
		return true
	}
	if node == procRoot {
		return base >= procRoot && base < sysRoot || base == procTask || base == procFDLink
	}
	if node == sysRoot {
		return base >= sysRoot && base < procTask
	}
	if node == devRoot {
		return base >= devNull && base < procRoot
	}
	if node == devPts {
		return base == ptsSlave || base == ptsMaster
	}
	return node == 2 && id < devNull
}
func (p *page) volumeFlags(id uint64) uint64 {
	if id >= ramBase {
		root := p.ram().volume(id)
		if root == lockRoot {
			return mountFlags[lockMount]
		}
		if root >= runRoot && root <= tmpRoot {
			return mountFlags[runMount+root-runRoot]
		}
	}
	if id < devNull {
		return mountFlags[0]
	}
	if p.inVolume(id, devPts) {
		return mountFlags[4]
	}
	if p.inVolume(id, devRoot) {
		return mountFlags[3]
	}
	if p.inVolume(id, sysRoot) {
		return mountFlags[2]
	}
	return mountFlags[1]
}
func (p *page) volumeStat(id uint64) uint64 {
	flags := p.volumeFlags(id)
	if id >= devNull && id < ramBase {
		for i := 8; i < 16; i++ {
			p[i] = 0
		}
		p[9] = 4096
		switch {
		case p.inVolume(id, devPts):
			p[8] = 0x1cd1
		case p.inVolume(id, devRoot):
			p[8] = 0x1021994
		case p.inVolume(id, sysRoot):
			p[8] = 0x62656572
		default:
			p[8] = 0x9fa0
		}
	} else if err := p.fs(20, id, 0, 0, 0); int64(err) < 0 {
		return err
	}
	p[16] = 32 | flags
	return 0
}
