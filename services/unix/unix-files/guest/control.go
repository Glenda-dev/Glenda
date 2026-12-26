package guest

// Map logical endpoints 1 and 2 back to locally allocated socket handles.
// Terminal descriptors are already supplied by the target's own grants.
// Refuse any object outside the admitted, idle control channel closure.
func (p *page) controlState() uint64 {
	stage, mode := p[4], p[5]
	if p[3] < 16384 || p[2]&7 != 0 || stage != 4 && stage != 5 || mode != 1 && mode != 2 {
		return invalid
	}
	b := (*[2048]uint64)(address(p[2]))
	if b[0] != 0x131434e47 || b[1] != stage {
		return invalid
	}
	var pair [2]uint16
	var refs [2]uint64
	for pid := uint64(2); pid <= 3; pid++ {
		t := &tasks[pid]
		if t.cwd != runRoot || t.root != runRoot || tableOwner[pid] != 0 {
			return ^uint64(17)
		}
		for i := uint64(0); i < limit; i++ {
			slot := &t.files[i]
			o := &objects[slot.index]
			j := 640 + ((pid-2)*limit+i)*4
			if i < 3 {
				if slot.index == 0 || o.kind != console || o.inode != devConsole || o.revoked {
					return badFD
				}
				if mode == 1 {
					b[j], b[j+1] = 3, o.flags
					if slot.cloexec {
						b[j+2] = 1
					}
				} else if b[j] != 3 || b[j+1] != o.flags || b[j+2] > 1 {
					return invalid
				} else {
					slot.cloexec = b[j+2] != 0
				}
				continue
			}
			if mode == 1 {
				if slot.index == 0 {
					continue
				}
				if o.kind != socketKind || o.revoked || o.owner != 2 || o.pathNode != 0 || streamRights[o.inode%64].count != 0 {
					return busy
				}
				k := 0
				if pair[0] != 0 && pair[0] != slot.index {
					k = 1
				}
				if pair[k] != 0 && pair[k] != slot.index {
					return busy
				}
				pair[k] = slot.index
				refs[k]++
				b[2046+k] = o.inode
				b[j], b[j+1] = uint64(k+1), o.flags
				if slot.cloexec {
					b[j+2] = 1
				}
				continue
			}
			if b[j] == 0 {
				if slot.index != 0 {
					return busy
				}
				continue
			}
			if b[j] > 2 || b[j+1]&^uint64(2|nonblock|asyncFlag) != 0 || b[j+1]&3 != 2 || b[j+2] > 1 {
				return invalid
			}
			k := b[j] - 1
			id := b[2046+k]
			if id == 0 {
				return badFD
			}
			if stage == 4 {
				if slot.index != 0 {
					return busy
				}
				if pair[k] == 0 {
					if t.install(i, socketKind, id, b[j+1], 2) != i {
						return tableFull
					}
					pair[k] = slot.index
				} else {
					slot.index = pair[k]
					objects[slot.index].refs++
				}
				slot.cloexec = b[j+2] != 0
				o = &objects[slot.index]
			}
			if slot.index == 0 || o.kind != socketKind || o.inode != id || o.flags != b[j+1] || slot.cloexec != (b[j+2] != 0) || pair[k] != 0 && pair[k] != slot.index {
				return badFD
			}
			pair[k] = slot.index
			refs[k]++
		}
	}
	for k := 0; k < 2; k++ {
		if pair[k] == 0 || refs[k] != objects[pair[k]].refs {
			return badFD
		}
		writer, reader := b[2046+k], b[2047-k]
		r := &readers[writer%64]
		j := 560 + 4*k
		if mode == 1 {
			if r.writer == writer && r.reader == reader {
				b[j], b[j+1], b[j+2] = r.pid, r.uid, r.euid
				if r.enabled {
					b[j+3] = 1
				}
			}
		} else {
			if b[j] != 0 && b[j] != 2 && b[j] != 3 || b[j+3] > 1 || b[j] != 0 && (b[j+1] != p[26] || b[j+2] != p[28]) {
				return invalid
			}
			*r = asyncReader{writer: writer, reader: reader, pid: b[j], uid: b[j+1], euid: b[j+2], enabled: b[j+3] != 0}
		}
	}
	return 0
}
