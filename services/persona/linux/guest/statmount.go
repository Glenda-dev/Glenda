//go:build glendaguest

package guest

// Linux 6.12 mnt_id_req v0/v1, with zero-extended future arguments.
// Glenda has one mount namespace. Its ID is local to the running system.
const (
	localMountNS = 1
	mountMask    = 0xff | 0x200 | 0x1000 // 6.12, SB_SOURCE and SUPPORTED_MASK
	mountHead    = 512
)

func (p *page) mountInfo(n, req, out, capacity, flags uint64) int64 {
	list := n == 458
	if flags > 1 || !list && flags != 0 {
		return -22
	}
	size := capacity
	if list {
		if capacity > 1000000 {
			return -75
		}
		size *= 8
	}
	if out > userLimit || size > userLimit-out {
		return -14
	}
	if p.copyin(req, 0, 4) < 0 {
		return -14
	}
	length := p.word(0) & 0xffffffff
	if length > 4096 {
		return -7
	}
	if length < 24 {
		return -22
	}
	p.set(24, 0)
	if p.copyin(req, 0, length) < 0 {
		return -14
	}
	for j := uint64(32); j < length; j++ {
		if p.get(j) != 0 {
			return -7
		}
	}
	id, param, ns := p.word(8), p.word(16), p.word(24)
	if p.word(0)>>32 != 0 || id <= 1<<31 || list && param != 0 && param <= 1<<31 {
		return -22
	}
	if ns != 0 && ns != localMountNS {
		return -2
	}
	if !list && capacity == mountHead && param&(0x38|0x80|0x200) != 0 {
		return -75
	}
	rc := p.files(27, n, id, param, flags)
	if rc < 0 {
		return rc
	}
	if list {
		if uint64(rc) > 10 {
			return -5
		}
		if uint64(rc) > capacity {
			rc = int64(capacity)
		}
		if rc != 0 && p.copyout(out, 0, uint64(rc)*8) < 0 {
			return -14
		}
		return rc
	}
	if rc != 0 || p[12] > 64 || p[13] > 64 || p[14] >= 4096 || p[15] > 64 {
		return -5
	}
	total := p.packMount(id, param&mountMask)
	if total > capacity {
		if total > mountHead {
			return -75
		}
		total = capacity // Numeric-only queries may request a prefix.
	}
	p.set(0, total|p.word(0)&0xffffffff00000000)
	if total != 0 && p.copyout(out, 0, total) < 0 {
		return -14
	}
	return 0
}

func (p *page) mountString(end, start, size uint64) uint64 {
	for j := uint64(0); j < size; j++ {
		p.put(end+j, p.get(start+j))
	}
	p.put(end+size, 0)
	return end + size + 1
}

func (p *page) packMount(id, mask uint64) uint64 {
	p.zero(mountHead)
	p.set(8, mask)
	if mask&1 != 0 {
		p.set(16, p[9]<<32)
		p.set(24, p[11])
		p.set(32, p[10]&1)
	}
	if mask&2 != 0 {
		p.set(40, id)
		p.set(48, p[8])
		p.set(56, id&0xffffffff|p[8]<<32)
		p.set(64, p[10]&15)
		p.set(72, 1<<18) // MS_PRIVATE: no peers, master or propagation source.
	}
	if mask&64 != 0 {
		p.set(112, localMountNS)
	}
	if mask&0x1000 != 0 {
		p.set(144, mountMask)
	}
	// The only mount roots are whole filesystems. Append the variable-length mount point last so
	// a long root bind cannot overwrite the fixed-size input strings.
	end := uint64(mountHead)
	if mask&32 != 0 {
		p.set(32, p.word(32)|(end-mountHead)<<32)
		end = p.mountString(end, 1024, p[12])
	}
	if mask&8 != 0 {
		p.set(104, end-mountHead)
		p.put(end, '/')
		p.put(end+1, 0)
		end += 2
	}
	if mask&128 != 0 {
		p.set(0, (end-mountHead)<<32)
		end = p.mountString(end, 896, p[15])
	}
	if mask&0x200 != 0 {
		p.set(120, (end-mountHead)<<32)
		end = p.mountString(end, 1088, p[13])
	}
	if mask&16 != 0 {
		p.set(104, p.word(104)|(end-mountHead)<<32)
		end = p.mountString(end, 1152, p[14])
	}
	return end
}
