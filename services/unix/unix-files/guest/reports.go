package guest

// Capture only state owned by unix-files. The serialized loan and the
// metadata words are valid for this call alone.
func (o *description) status(p *page, off, count uint64) uint64 {
	base, slot := baseNode(o.inode), ownerSlot(o.inode)
	var n uint64
	op := uint64(viewsRead)
	b := p.data()
	p[18] = o.owner
	switch base {
	case procTaskSmaps:
		if slot != p[21] || o.owner != p.pid() {
			return ^uint64(12)
		}
		return call(p[0], 0, 28, off, count, 0, 0)
	case procTaskInfo, procTaskMounts:
		op = viewsMounts
		p[17] = 0
		for j := uint64(0); j < mountCount; j++ {
			if p.mounted(j) {
				p[17] |= (16 | mountFlags[j]) << (j * 5)
			}
		}
		if linkMount.target != 0 {
			n = linkMount.length
			for j := uint64(0); j < n; j++ {
				b[4096+j] = linkMount.path[j]
			}
		}
	case procTaskEnv, procTaskCmd, procStatus, procTaskStat, procTaskComm:
		if slot == 0 || slot >= uint64(len(tasks)) {
			return noEntry
		}
		t := &tasks[slot]
		if base == procTaskEnv {
			if !p.mayInspect(slot) {
				return ^uint64(12)
			}
			n = t.envBytes
			for j := uint64(0); j < n; j++ {
				b[j] = t.env[j]
			}
		} else if base == procTaskCmd {
			n = t.argcBytes
			for j := uint64(0); j < n; j++ {
				b[j] = t.argv[j]
			}
		} else {
			start := t.exeLen
			for start > 0 && t.exe[start-1] != '/' {
				start--
			}
			for n < 15 && start+n < t.exeLen {
				b[4096+n] = t.exe[start+n]
				n++
			}
		}
	}
	return call(p[0], viewsHandle, op, o.inode, off, count, n)
}
func (p *page) writeReport(node, count uint64) uint64 {
	return call(p[0], viewsHandle, viewsWrite, node, count, 0, 0)
}
func (p *page) label(selector, write, length uint64) uint64 {
	return call(p[0], viewsHandle, viewsLabel, selector, write, length, 0)
}
