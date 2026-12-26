package guest

// A non-recursive root bind exposes the underlying ext4 tree, excluding
// nested mounts. Track its identity separately from the backend inode so
// relative lookup, directory descriptors and .. preserve the namespace.
const bound = uint64(1 << 30)

type bindMount struct {
	parent, target, length uint64
	path                   [4096]byte
}

var linkMount bindMount

func isBound(id uint64) bool { return id < devNull && id&bound != 0 }
func (p *page) bindRoot(n uint64) uint64 {
	if linkMount.target != 0 {
		return busy
	}
	b := p.data()
	if n < 2 || b[0] != '/' {
		return invalid
	}
	for j := uint64(0); j < n; j++ {
		if b[j] < 33 || b[j] == '\\' {
			return invalid
		}
		linkMount.path[j] = b[j]
	}
	target, _ := p.walk(volumeRoot, volumeRoot, n, false, false, false, 0)
	if int64(target) < 0 {
		return target
	}
	if target == 2 || target >= devNull {
		return invalid
	}
	if p[9]&0170000 != 0040000 {
		return notDir
	}
	if rc := p.reference(21, target); int64(rc) < 0 {
		return rc
	}
	linkMount.target, linkMount.parent, linkMount.length = target, resolvedParent, n
	mountEpoch[9]++
	return 0
}
func (p *page) unbindRoot(n uint64) uint64 {
	if n != linkMount.length {
		return invalid
	}
	for j := uint64(0); j < n; j++ {
		if p.data()[j] != linkMount.path[j] {
			return invalid
		}
	}
	for j := 1; j < len(objects); j++ {
		if objects[j].refs > 0 && isBound(objects[j].inode) {
			return busy
		}
	}
	for j := 1; j < len(tasks); j++ {
		if isBound(tasks[j].cwd) {
			return busy
		}
	}
	if rc := p.reference(22, linkMount.target); int64(rc) < 0 {
		return rc
	}
	linkMount.target, linkMount.length = 0, 0
	return 0
}
