package guest

// The process root is independent of cwd. Absolute lookups start here,
// including absolute symlink targets. A retained directory descriptor may
// move across the boundary after open, so check ancestry at time of use.
const (
	volumeRoot       = 2
	deniedPath       = ^uint64(12) // EACCES
	requireReachable = 1 << 32     // stat_at for fd-based link and execution
)

// The caller must have saved any pending pathname before borrowing the loan.
func (p *page) below(dir, root uint64) uint64 {
	if root == volumeRoot {
		return 0
	}
	for depth := 0; depth < 4096; depth++ {
		if dir == root {
			return 0
		}
		// Native roots are private tmpfs views. Follow the same checked
		// parent chain only inside the authorized volume.
		inside := p[500] == nativeVolume && root == runRoot && p.ram().volume(dir) == runRoot
		if !inside && (dir <= volumeRoot || dir >= devNull || isBound(dir)) {
			return deniedPath
		}
		buf := p.data()
		buf[0], buf[1] = '.', '.'
		parent := p.fs(23, dir, 0, 2, 0)
		if int64(parent) < 0 {
			return parent
		}
		if parent == dir {
			return deniedPath
		}
		dir = parent
	}
	return loop
}

func (t *task) setRoot(p *page, node uint64) uint64 {
	if node == t.root {
		return 0
	}
	if rc := p.reference(21, node); int64(rc) < 0 {
		return rc
	}
	if rc := p.reference(22, t.root); int64(rc) < 0 {
		p.reference(22, node)
		return rc
	}
	t.root = node
	return 0
}
