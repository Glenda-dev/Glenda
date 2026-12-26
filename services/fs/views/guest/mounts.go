package guest

func (p *page) mounts(info bool, length, flags uint64) uint64 {
	b := p.data()
	pos := uint64(0)
	for j := uint64(0); j < mountCount; j++ {
		options := flags >> (5 * j) & 31
		if options&16 == 0 {
			continue
		}
		path, kind, source, _ := mountPoint(j)
		if info {
			id, parent := j+1, uint64(1)
			if j == lockMount {
				// Keep mount ID 9 for the existing root bind. /run is ID 6.
				id, parent = 10, runMount+1
			}
			pos = b.decimal(pos, id)
			if j == 4 || j == 6 {
				parent = 4
			}
			pos = b.decimal(b.text(pos, " "), parent)
			pos = b.decimal(b.text(pos, " 0:"), id)
			pos = b.text(pos, " / ")
		} else {
			pos = b.text(b.text(pos, source), " ")
		}
		pos = b.text(b.text(pos, path), " ")
		if !info {
			pos = b.text(b.text(pos, kind), " ")
		}
		pos = b.mountOptions(pos, options)
		if info {
			pos = b.text(b.text(b.text(b.text(pos, " - "), kind), " "), source)
			if options&1 != 0 {
				pos = b.text(pos, " ro\n")
			} else {
				pos = b.text(pos, " rw\n")
			}
		} else {
			pos = b.text(pos, " 0 0\n")
		}
	}
	if length != 0 {
		if info {
			pos = b.text(pos, "9 1 0:1 / ")
		} else {
			pos = b.text(pos, "/dev/vda ")
		}
		for j := uint64(0); j < length; j++ {
			b[pos] = b[4096+j]
			pos++
		}
		if !info {
			pos = b.text(pos, " ext4")
		}
		pos = b.text(pos, " ")
		pos = b.mountOptions(pos, flags)
		if info {
			pos = b.text(pos, " - ext4 /dev/vda ")
			if flags&1 != 0 {
				pos = b.text(pos, "ro\n")
			} else {
				pos = b.text(pos, "rw\n")
			}
		} else {
			pos = b.text(pos, " 0 0\n")
		}
	}
	return pos
}

func (b *buffer) mountOptions(pos, options uint64) uint64 {
	if options&1 != 0 {
		pos = b.text(pos, "ro")
	} else {
		pos = b.text(pos, "rw")
	}
	if options&2 != 0 {
		pos = b.text(pos, ",nosuid")
	}
	if options&4 != 0 {
		pos = b.text(pos, ",nodev")
	}
	if options&8 != 0 {
		pos = b.text(pos, ",noexec")
	}
	return pos
}
