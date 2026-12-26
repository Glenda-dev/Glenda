package guest

// A ring has no VFS inode. Its bounded persona slot follows the owning
// file table, while the unique open-description key survives dup and fork.
const ringKind = 11

func (t *task) ringFD(p *page, slot uint64) uint64 {
	fd := t.free(0)
	if fd == tooMany {
		return fd
	}
	var used uint64
	for j := range t.files {
		o := &objects[t.files[j].index]
		if o.kind == ringKind && o.owner == slot {
			used |= 1 << o.inode
		}
	}
	for i := uint64(0); i < 8; i++ {
		if used&(1<<i) != 0 {
			continue
		}
		if rc := t.install(fd, ringKind, i, closeExec|2, slot); rc != fd {
			return rc
		}
		index := t.files[fd].index
		objects[index].offset = 4 | 0x100
		p[8], p[9] = objects[index].generation<<16|uint64(index), i
		return fd
	}
	return tooMany
}

// Only the Linux persona can call method 34. Validate generation and
// file-table ownership independently of the supplied readiness bits.
func (p *page) updateRing(slot, key, level uint64) uint64 {
	if level != 8 && level&^5 != 0 {
		return invalid
	}
	index := uint16(key)
	if index == 0 || int(index) >= len(objects) {
		return badFD
	}
	o := &objects[index]
	if o.refs == 0 || o.generation != key>>16 || o.kind != ringKind || o.owner != slot {
		return badFD
	}
	if level&1 != 0 {
		level |= 0x40
	}
	if level&4 != 0 {
		level |= 0x100
	}
	if level != o.offset {
		o.offset = level
		if edgeSets[index] != 0 {
			o.rearm(p, slot, index)
		}
	}
	return 0
}
