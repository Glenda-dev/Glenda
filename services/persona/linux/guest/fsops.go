//go:build glendaguest

package guest

// All three Linux ABIs share statx and statfs. AMD64 has a distinct stat.
// All fields are little endian. Unreported data and padding are zeroed before
// publishing the result to the caller.
const (
	fsCWD       = ^uint64(99)
	fsNoFollow  = 0x100
	fsEmptyPath = 0x1000
	fsReachable = 1 << 32 // internal stat_at check for executable or link source
	fsFiles     = 9
)

func (p *page) fsPermission(want uint64, effective bool) bool {
	uid, gid := p[26], p[27]
	if effective {
		uid, gid = p[28], p[29]
	}
	mode := p[9]
	if uid == 0 {
		return want&1 == 0 || mode&0170000 == 0040000 || mode&0111 != 0
	}
	if uid == p[11] {
		mode >>= 6
	} else if p.fsGroup(gid, p[12]) {
		mode >>= 3
	}
	return mode&want == want
}

func (p *page) fsStatAt(dir, path, flags uint64) int64 {
	if flags&^(fsNoFollow|0x800|fsEmptyPath) != 0 {
		return -22
	}
	if path == 0 && flags&fsEmptyPath != 0 {
		return p.call(fsFiles, 8, dir, flags, 0, 0)
	}
	n := p.path(path)
	if n < 0 {
		return n
	}
	return p.call(fsFiles, 8, dir, flags, uint64(n), 0)
}

func (p *page) fsStatResult(user uint64, extended bool) int64 {
	ino, mode, size, uid, gid, links, blocks, dev := p[8], p[9], p[10], p[11], p[12], p[13], p[14], p[18]
	length := uint64(128)
	if extended {
		length = 256
	} else if p[1] == 62 {
		length = 144
	}
	for i := uint64(0); i < length; i += 8 {
		p.set(i, 0)
	}
	if extended {
		p.set(0, 0x7ff|4096<<32)
		p.set(16, links|uid<<32)
		p.set(24, gid|mode<<32)
		p.set(32, ino)
		p.set(40, size)
		p.set(48, blocks)
		p.set(64, p[15])
		p.set(96, p[17])
		p.set(112, p[16])
		p.set(128, (dev>>8)&4095|((dev&255)|((dev>>12)&0xfffff00))<<32)
		p.set(136, 1<<32)
	} else {
		if ino >= 1<<40 {
			p.set(0, 2)
		} else {
			p.set(0, 1)
		}
		if p[1] == 62 {
			p.x86Stat(ino, mode, size, uid, gid, links, blocks, dev)
			return p.copyout(user, 0, length)
		}
		p.set(8, ino)
		p.set(16, mode|links<<32)
		p.set(24, uid|gid<<32)
		p.set(32, dev)
		p.set(48, size)
		p.set(56, 4096)
		p.set(64, blocks)
		p.set(72, p[15])
		p.set(88, p[16])
		p.set(104, p[17])
	}
	return p.copyout(user, 0, length)
}

func (p *page) fsVolume(user uint64) int64 {
	for i := uint64(0); i < 120; i += 8 {
		p.set(i, 0)
	}
	flags := uint64(32)
	kind := p[9] & 0170000
	if kind == 0010000 || kind == 0140000 && p[8]&(1<<62) != 0 {
		if kind == 0010000 {
			p.set(0, 0x50495045)
		} else {
			p.set(0, 0x534f434b)
		}
		p.set(8, 4096)
	} else {
		if err := p.call(fsFiles, 60, p[8], 0, 0, 0); err < 0 {
			return err
		}
		for i := uint64(0); i < 8; i++ {
			p.set(i*8, p[8+i])
		}
		flags = p[16]
	}
	p.set(64, 255)
	p.set(72, 4096)
	p.set(80, flags)
	return p.copyout(user, 0, 120)
}

// Linux groups each xattr operation as pathname, nofollow pathname and fd.
// The backend takes a packed attribute name and value, without a terminator.
func (p *page) fsAttribute(n, a, b, c, d, e uint64) int64 {
	kind, form := (n-5)/3, (n-5)%3
	var err int64
	if form == 2 {
		err = p.call(fsFiles, 7, a, 0, 0, 0)
	} else {
		err = p.fsStatAt(fsCWD, a, form*fsNoFollow)
	}
	if err < 0 {
		return err
	}
	ino := p[8]
	if ino>>32 != 0 && ino < 1<<40 || p[9]&0170000 == 0010000 {
		return -95
	}
	want := uint64(4)
	if kind == 0 || kind == 3 {
		want = 2
	}
	if !p.fsPermission(want, true) {
		return -13
	}
	var length uint64
	if kind != 2 {
		name := p.path(b)
		if name < 0 {
			return name
		}
		if name == 0 || name > 255 {
			return -34
		}
		length = uint64(name)
	}
	switch kind {
	case 0:
		if d > 65536 {
			return -7
		}
		if d != 0 {
			if rc := p.copyin(c, length, d); rc < 0 {
				return rc
			}
		}
		return p.call(fsFiles, 54, ino, e, length, d)
	case 2:
		c, d = b, c
	case 3:
		return p.call(fsFiles, 57, ino, 0, length, 0)
	}
	if d > 65536 {
		d = 65536
	}
	count := p.call(fsFiles, 54+kind, ino, 0, length, d)
	if count > 0 && d != 0 {
		if uint64(count) > d {
			return -34
		}
		if rc := p.copyout(c, 0, uint64(count)); rc < 0 {
			return rc
		}
	}
	return count
}

// fsParent leaves the leaf in the loan and its byte length in word 18.
func (p *page) fsParent(dir, path uint64, allowSlash bool) int64 {
	n := p.path(path)
	if n < 0 {
		return n
	}
	if n == 0 {
		return -2
	}
	if !allowSlash && p.get(uint64(n)-1) == '/' {
		return -20
	}
	parent := p.call(fsFiles, 23, dir, uint64(n), 0, 0)
	if parent < 0 {
		return parent
	}
	if !p.fsPermission(3, true) {
		return -13
	}
	if p[18] == 0 || p[18] > 255 {
		return -5
	}
	return parent
}

// A sticky directory permits removal by its owner, the entry owner or
// root. Lookup is one component and must not dereference the target.
func (p *page) fsSticky(parent, length uint64) int64 {
	if p[9]&01000 == 0 || p[28] == 0 || p[28] == p[11] {
		return 0
	}
	rc := p.call(fsFiles, 42, parent, 1, length, 0)
	if rc == -2 {
		return 0
	}
	if rc < 0 {
		return rc
	}
	if p[28] != p[11] {
		return -1
	}
	return 0
}

// Serialized calls permit one bounded scratch area. The second path lookup
// overwrites the loan, so save only the source leaf or symbolic link target.
var fsScratch [4096]byte

func (p *page) fsChange(n, a, b, c, d, e uint64) int64 {
	var op, dir, arg, name, extra uint64
	switch n {
	case 33, 34, 35:
		if n == 35 && c&^0x200 != 0 {
			return -22
		}
		if n == 34 {
			rc := p.fsStatAt(a, b, fsNoFollow)
			if rc == 0 {
				return -17
			}
			if rc != -2 {
				return rc
			}
		}
		parent := p.fsParent(a, b, n == 34 || n == 35 && c == 0x200)
		if parent < 0 {
			return parent
		}
		dir, name = uint64(parent), p[18]
		if n == 35 {
			if err := p.fsSticky(dir, name); err < 0 {
				return err
			}
			return p.call(fsFiles, 49, dir, c>>9, name, 0)
		}
		mode := c & 07777 &^ p[30]
		if n == 34 {
			mode |= 0040000
		} else {
			if c&0170000 != 0 && c&0170000 != 0100000 {
				return -95
			}
			mode |= 0100000
		}
		gid := p[29]
		if p[9]&02000 != 0 {
			gid = p[12]
			if n == 34 {
				mode |= 02000
			}
		}
		if n != 34 && p[28] != 0 && !p.fsGroup(p[29], gid) {
			mode &^= 02000
		}
		p[11], p[12] = p[28], gid
		op, arg = 7, mode
	case 36:
		length := p.path(a)
		if length < 0 {
			return length
		}
		if length == 0 {
			return -2
		}
		if length >= 4096 {
			return -36
		}
		extra = uint64(length)
		for i := uint64(0); i < extra; i++ {
			fsScratch[i] = p.get(i)
		}
		parent := p.fsParent(b, c, false)
		if parent < 0 {
			return parent
		}
		dir, name = uint64(parent), p[18]
		for i := uint64(0); i < extra; i++ {
			p.put(name+i, fsScratch[i])
		}
		if p[9]&02000 == 0 {
			p[12] = p[29]
		}
		p[11] = p[28]
		op = 12
	case 37:
		if e&^(0x400|fsEmptyPath) != 0 {
			return -22
		}
		flags := e & fsEmptyPath
		if e&0x400 == 0 {
			flags |= fsNoFollow
		}
		size := p.path(b)
		if size < 0 {
			return size
		}
		if rc := p.files(8, a, flags|fsReachable, uint64(size), 0); rc < 0 {
			return rc
		}
		if p[9]&0170000 == 0040000 {
			return -1
		}
		if p[8]>>32 != 0 && p[8] < 1<<40 || p[9]&0170000 == 0010000 {
			return -18
		}
		if p[28] != 0 && p[28] != p[11] && (p[9]&0170000 != 0100000 || p[9]&04000 != 0 || p[9]&02010 == 02010 || !p.fsPermission(6, true)) {
			return -1
		}
		arg = p[8]
		parent := p.fsParent(c, d, false)
		if parent < 0 {
			return parent
		}
		op, dir, name = 10, uint64(parent), p[18]
	case 38, 276:
		if n == 276 {
			if e&^1 != 0 {
				return -95
			}
			if e == 1 {
				rc := p.fsStatAt(c, d, fsNoFollow)
				if rc == 0 {
					return -17
				}
				if rc != -2 {
					return rc
				}
			}
		}
		src := p.fsParent(a, b, true)
		if src < 0 {
			return src
		}
		name = p[18]
		if err := p.fsSticky(uint64(src), name); err < 0 {
			return err
		}
		for i := uint64(0); i < name; i++ {
			fsScratch[i] = p.get(i)
		}
		dst := p.fsParent(c, d, true)
		if dst < 0 {
			return dst
		}
		extra = p[18]
		if err := p.fsSticky(uint64(dst), extra); err < 0 {
			return err
		}
		for i := extra; i > 0; i-- {
			p.put(name+i-1, p.get(i-1))
		}
		for i := uint64(0); i < name; i++ {
			p.put(i, fsScratch[i])
		}
		op, dir, arg = 11, uint64(src), uint64(dst)
	}
	if rc := p.call(fsFiles, 40+op, dir, arg, name, extra); rc < 0 {
		return rc
	}
	return 0
}

// The backend currently persists timestamp seconds only. Validate both
// timespec fields before issuing one masked inode update.
func (p *page) fsTimes(ptr uint64) int64 {
	if ptr != 0 {
		if rc := p.copyin(ptr, 0, 32); rc < 0 {
			return rc
		}
	}
	mask := uint64(0)
	explicit := false
	for i := uint64(0); i < 2; i++ {
		sec, nsec := p[19], uint64(0x3fffffff)
		if ptr != 0 {
			sec, nsec = p.word(i*16), p.word(i*16+8)
		}
		switch nsec {
		case 0x3ffffffe:
			continue
		case 0x3fffffff:
			sec = p[19]
		default:
			if nsec >= 1000000000 {
				return -22
			}
			if sec > 0xffffffff {
				return -75
			}
			explicit = true
		}
		p[15+i] = sec
		mask |= 8 << i
	}
	if mask == 0 {
		return 0
	}
	if p[28] != 0 && p[28] != p[11] {
		if explicit {
			return -1
		}
		if !p.fsPermission(2, true) {
			return -13
		}
	}
	return p.call(fsFiles, 53, p[8], mask, 0, 0)
}

func (p *page) fsOwner(uid, gid uint64) int64 {
	uid, gid = uid&0xffffffff, gid&0xffffffff
	mask := uint64(0)
	if uid != 0xffffffff {
		if p[28] != 0 && (p[28] != p[11] || uid != p[11]) {
			return -1
		}
		p[11] = uid
		mask |= 2
	}
	if gid != 0xffffffff {
		if p[28] != 0 && (p[28] != p[11] || gid != p[12] && !p.fsGroup(p[29], gid)) {
			return -1
		}
		p[12] = gid
		mask |= 4
	}
	if mask == 0 {
		return 0
	}
	if p[9]&0170000 != 0040000 {
		p[9] &^= 06000
		mask |= 1
	}
	return p.call(fsFiles, 53, p[8], mask, 0, 0)
}

// fsops translates the asm-generic Linux file syscalls. All user memory
// goes through checked copies. Only scalar fields survive nested requests.
func (p *page) fsops(n, a, b, c, d, e, f uint64) int64 {
	if n >= 5 && n <= 16 {
		return p.fsAttribute(n, a, b, c, d, e)
	}
	if n >= 33 && n <= 38 || n == 276 {
		return p.fsChange(n, a, b, c, d, e)
	}
	var rc int64
	switch n {
	case 43, 45:
		rc = p.fsStatAt(fsCWD, a, 0)
	case 44, 52, 55, 80:
		rc = p.call(fsFiles, 7, a, 0, 0, 0)
	case 46:
		rc = p.call(fsFiles, 25, a, 0, 0, 0)
	case 48, 439:
		if n == 48 {
			d = 0
		}
		if c&^7 != 0 || d&^(fsNoFollow|fsEmptyPath|0x200) != 0 {
			return -22
		}
		uid, gid := p[28], p[29]
		if d&0x200 == 0 {
			p[28], p[29] = p[26], p[27]
		}
		rc = p.fsStatAt(a, b, d&^0x200)
		p[28], p[29] = uid, gid
		if rc < 0 {
			return rc
		}
		if !p.fsPermission(c, d&0x200 != 0) {
			return -13
		}
		return 0
	case 50:
		return p.call(fsFiles, 24, a, 0, 0, 0)
	case 53, 452:
		if n == 53 {
			d = 0
		}
		if d&^(fsNoFollow|fsEmptyPath) != 0 {
			return -22
		}
		rc = p.fsStatAt(a, b, d)
	case 54:
		if e&^(fsNoFollow|fsEmptyPath) != 0 {
			return -22
		}
		rc = p.fsStatAt(a, b, e)
	case 78:
		if d == 0 || int32(d) <= 0 {
			return -22
		}
		length := p.path(b)
		if length < 0 {
			return length
		}
		count := p.call(fsFiles, 9, a, d, uint64(length), 0)
		if count <= 0 {
			return count
		}
		if err := p.copyout(c, 0, uint64(count)); err < 0 {
			return err
		}
		return count
	case 79:
		rc = p.fsStatAt(a, b, d)
	case 88:
		if d&^(fsNoFollow|fsEmptyPath) != 0 {
			return -22
		}
		if b == 0 {
			if d != 0 {
				return -22
			}
			rc = p.call(fsFiles, 7, a, 0, 0, 0)
		} else {
			rc = p.fsStatAt(a, b, d)
		}
	case 291:
		if d&0x80000000 != 0 || c&0x6000 == 0x6000 {
			return -22
		}
		rc = p.fsStatAt(a, b, c&^0x6000)
	default:
		return -38
	}
	if rc < 0 {
		return rc
	}
	switch n {
	case 43, 44:
		return p.fsVolume(b)
	case 79:
		return p.fsStatResult(c, false)
	case 80:
		return p.fsStatResult(b, false)
	case 291:
		return p.fsStatResult(e, true)
	}
	kind := p[9] & 0170000
	if p[8]>>32 != 0 && p[8] < 1<<40 && kind != 0020000 && kind != 0140000 || kind == 0010000 || kind == 0140000 && p[8]&(1<<62) != 0 {
		return -30
	}
	switch n {
	case 45, 46:
		if int64(b) < 0 {
			return -22
		}
		if p[9]&0170000 == 0040000 {
			return -21
		}
		if p[9]&0170000 != 0100000 {
			return -22
		}
		if n == 45 && !p.fsPermission(2, true) {
			return -13
		}
		return p.call(fsFiles, 48, p[8], b, 0, 0)
	case 52, 53, 452:
		if p[28] != 0 && p[28] != p[11] {
			return -1
		}
		if p[9]&0170000 == 0120000 {
			return -95
		}
		if n == 52 {
			c = b
		}
		if p[28] != 0 && !p.fsGroup(p[29], p[12]) {
			c &^= 02000
		}
		p[9] = c & 07777
		return p.call(fsFiles, 53, p[8], 1, 0, 0)
	case 54:
		return p.fsOwner(c, d)
	case 55:
		return p.fsOwner(b, c)
	case 88:
		return p.fsTimes(c)
	}
	return -38
}

func (p *page) fsGroup(primary, gid uint64) bool {
	if primary == gid {
		return true
	}
	for j := uint64(0); j < p[160] && j < 64; j++ {
		if p[161+j] == gid {
			return true
		}
	}
	return false
}
