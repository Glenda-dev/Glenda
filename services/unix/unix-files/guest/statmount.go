package guest

// One namespace snapshot per serialized call. Keep slot numbers, legacy IDs
// and lifetime IDs distinct: the root bind occupies ID 9, /run/lock ID 10.
func mountUnique(id uint64) uint64 {
	return (uint64(mountEpoch[id])+1)<<32 | id
}

func mountParent(id uint64) uint64 {
	switch id {
	case 5, 7:
		return 4
	case 10:
		return 6
	}
	return 1
}

func (p *page) mountActive(id uint64) bool {
	if id == 9 {
		return linkMount.target != 0
	}
	if id == 10 {
		return p.mounted(lockMount)
	}
	return id > 0 && id <= 8 && p.mounted(id-1)
}

// The normal op 27 root boundary also applies here. Unlike mount mutations,
// inspecting a reachable mount does not require a privileged UID.
func (p *page) queryMount(action, unique, cursor, reverse uint64) uint64 {
	id := unique & 255
	if action == 458 && unique == ^uint64(0) {
		id = 0
	} else if !p.mountActive(id) || unique != mountUnique(id) {
		return noEntry
	}
	b := p.data()
	if action == 458 {
		// There are at most ten mounts and two levels below the root.
		// Order by lifetime ID rather than position in the mount table.
		count := uint64(0)
		for j := uint64(1); j <= 10; j++ {
			if !p.mountActive(j) || j == id || id != 0 && id != 1 && mountParent(j) != id {
				continue
			}
			value := mountUnique(j)
			if cursor != 0 && (reverse == 0 && value <= cursor || reverse != 0 && value >= cursor) {
				continue
			}
			pos := count
			for pos > 0 {
				prev := b.load64((pos - 1) * 8)
				if reverse == 0 && prev < value || reverse != 0 && prev > value {
					break
				}
				b.store64(pos*8, prev)
				pos--
			}
			b.store64(pos*8, value)
			count++
		}
		return count
	}

	// Words 8..15 describe the parent, superblock, mount flags and four
	// byte strings. Linux-specific struct layout stays in the persona.
	dev, index := id, id-1
	if id == 9 {
		dev, index = 1, 0
	}
	if id == 10 {
		index = lockMount
	}
	path, kind, source, node := mountPoint(index)
	magic := uint64(0x1021994) // tmpfs, devtmpfs
	switch index {
	case 0:
		magic = 0xef53
	case 1:
		magic = 0x9fa0
	case 2:
		magic = 0x62656572
	case 4:
		magic = 0x1cd1
	}
	p[8], p[9], p[10], p[11] = mountUnique(mountParent(id)), dev, mountFlags[index], magic
	p[12] = b.text(1024, kind) - 1024
	p[13] = b.text(1088, source) - 1088
	// The options fit in 64 bytes, including a full decimal page quota.
	end := uint64(896)
	if index == 4 {
		if ptsMode == 0020600 {
			end = b.text(end, "gid=5,mode=600")
		} else {
			end = b.text(end, "gid=5,mode=620")
		}
	} else if index >= 5 && node >= ramBase && node <= tmpRoot {
		r := p.ram()
		if pages := r.quota[node-ramBase]; pages != 0 {
			end = b.decimal(b.text(end, "size="), pages*4)
			b[end] = 'k'
			end++
		}
		if mode := r.mountMode[node-ramBase]; mode != 01777 {
			if end > 896 {
				b[end] = ','
				end++
			}
			end = b.text(end, "mode=")
			for shift := 9; shift >= 0; shift -= 3 {
				if mode>>shift != 0 || shift == 0 {
					b[end] = '0' + byte(mode>>shift&7)
					end++
				}
			}
		}
	}
	p[15] = end - 896
	if id == 9 {
		for j := uint64(0); j < linkMount.length; j++ {
			b[1152+j] = linkMount.path[j]
		}
		p[14] = linkMount.length
	} else {
		p[14] = b.text(1152, path) - 1152
	}
	return 0
}
