//go:build glendaguest

package guest

func (p *page) credentialsCall(t *task, n, a, b, c uint64) int64 {
	if n == 158 {
		if a == 0 {
			return int64(t.groupCount)
		}
		if a < t.groupCount || int32(a) < 0 {
			return -22
		}
		for i := uint64(0); i < t.groupCount; i++ {
			p.set(i*4, t.groups[i])
		}
		if p.copyout(b, 0, t.groupCount*4) < 0 {
			return -14
		}
		return int64(t.groupCount)
	}
	if n == 159 {
		if t.euid != 0 {
			return -1
		}
		if a > 64 {
			return -22
		}
		if a != 0 && p.copyin(b, 0, a*4) < 0 {
			return -14
		}
		for i := uint64(0); i < a; i++ {
			t.groups[i] = uint64(uint32(p.word(i * 4)))
		}
		t.groupCount = a
		return 0
	}
	user := n == 145 || n == 146 || n == 147 || n == 148 || n == 151
	r, e, s := t.gid, t.egid, t.sgid
	if user {
		r, e, s = t.uid, t.euid, t.suid
	}
	if n == 148 || n == 150 {
		p.set(0, r)
		p.set(8, e)
		p.set(16, s)
		if p.copyout(a, 0, 4) < 0 || p.copyout(b, 8, 4) < 0 || p.copyout(c, 16, 4) < 0 {
			return -14
		}
		return 0
	}
	a, b, c = uint64(uint32(a)), uint64(uint32(b)), uint64(uint32(c))
	const ignore = 0xffffffff
	root := t.euid == 0
	switch n {
	case 143, 145:
		if !root && (a != ignore && a != e && a != r || b != ignore && b != r && b != s && b != e) {
			return -1
		}
		old := r
		if a != ignore {
			r = a
		}
		if b != ignore {
			e = b
		}
		if a != ignore || b != ignore && b != old {
			s = e
		}
	case 144, 146:
		if a == ignore {
			return -22
		}
		if root {
			r, s = a, a
		} else if a != r && a != s {
			return -1
		}
		e = a
	case 147, 149:
		if !root && (!knownID(a, r, e, s) || !knownID(b, r, e, s) || !knownID(c, r, e, s)) {
			return -1
		}
		if a != ignore {
			r = a
		}
		if b != ignore {
			e = b
		}
		if c != ignore {
			s = c
		}
	case 151, 152:
		if a == e || a == ignore {
			return int64(e)
		}
		return -95
	default:
		return -38
	}
	if user {
		t.uid, t.euid, t.suid = r, e, s
	} else {
		t.gid, t.egid, t.sgid = r, e, s
	}
	p.credentials(t)
	return p.proc(16, t.uid, t.euid, t.gid, t.egid)
}
func knownID(id, r, e, s uint64) bool { return id == 0xffffffff || id == r || id == e || id == s }
