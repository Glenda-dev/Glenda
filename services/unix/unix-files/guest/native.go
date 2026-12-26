package guest

import "unsafe"

const nativeVolume = 0x31414e47

// The authorized image catalogue is immutable. Import it once into the
// per-view tmpfs before exposing the root. No subsequent read consults a
// host path or bypasses UnixFiles' open descriptions.
var nativeName [4096]byte
var nativeScratch [8192]byte

func (t *task) nativeRoot(p *page, slot uint64) uint64 {
	r := p.ram()
	if r == nil || p[501]&^uint64(7) != 0 {
		return invalid
	}
	if !r.nativeReady {
		data, size := p[2], p[3]
		p[2], p[3] = uint64(uintptr(unsafe.Pointer(&nativeScratch))), 8192
		rc := r.importVolume(p)
		p[2], p[3] = data, size
		if rc != 0 {
			r.discard(runRoot)
			return rc
		}
		r.node(runRoot).parent = runRoot
		r.nativeReady = true
	}
	r.node(runRoot).refs += 2
	t.cwd, t.root = runRoot, runRoot
	for i := uint64(0); i < 3; i++ {
		if p[501]&(1<<i) == 0 {
			continue
		}
		if rc := t.install(i, console, devConsole, 2, slot); rc != i {
			for j := uint64(0); j < i; j++ {
				t.close(p, j)
			}
			r.node(runRoot).refs -= 2
			t.cwd, t.root = 0, 0
			return rc
		}
	}
	return 0
}

func (r *ramFS) importVolume(p *page) uint64 {
	path := uint64(uintptr(unsafe.Pointer(&nativeName)))
	for index := uint64(0); index < uint64(len(r.nodes)); index++ {
		n := call(p[0], 0, 20, index, path, 4095, 0)
		if n == 0 || int64(n) < 0 {
			return n
		}
		if n > 4095 {
			return tooLong
		}
		if nativeName[n-1] == '/' {
			return invalid
		}
		parent := runRoot
		start := uint64(0)
		for i := uint64(0); i <= n; i++ {
			if i < n && nativeName[i] != '/' {
				if nativeName[i] == 0 {
					return invalid
				}
				continue
			}
			count := i - start
			if count == 0 || count > 255 || (count == 1 && nativeName[start] == '.') ||
				(count == 2 && nativeName[start] == '.' && nativeName[start+1] == '.') {
				return invalid
			}
			for j := uint64(0); j < count; j++ {
				nativeScratch[j] = nativeName[start+j]
			}
			start = i + 1
			if i < n {
				next := r.find(parent, p.data(), 0, count)
				if next == 0 {
					p[11], p[12] = p[28], p[29]
					next = r.operate(p, 7, parent, 0040755, count, 0)
					if int64(next) < 0 {
						return next
					}
				}
				if r.node(next).mode&0170000 != 0040000 {
					return notDir
				}
				parent = next
				continue
			}
			p[11], p[12] = 0, 0
			id := r.operate(p, 7, parent, 0100444, count, 0)
			if int64(id) < 0 {
				return id
			}
			bytes := call(p[0], 0, 19, path, n, 0, 0)
			if int64(bytes) < 0 {
				return bytes
			}
			if bytes > uint64(len(r.data))*4096 {
				return noSpace
			}
			for off := uint64(0); off < bytes; {
				part := bytes - off
				if part > 8192 {
					part = 8192
				}
				src := call(p[0], 0, 19, path, n, off, part)
				if src == 0 || int64(src) >= -4095 && int64(src) < 0 || src > ^uint64(0)-part {
					return ioError
				}
				for j := uint64(0); j < part; j++ {
					nativeScratch[j] = *(*byte)(address(src + j))
				}
				rc := r.transfer(r.node(id), p, true, off, 0, part)
				if rc != part {
					return ioError
				}
				off += part
			}
		}
	}
	return noSpace
}

// Native F12 file-to-stream operation. Pin both descriptions for the entire
// serialized request. Transfer via a bounded service loan, without issuing
// user-level read/write requests or advancing either offset on EAGAIN.
func (t *task) nativeTransfer(p *page, in, out, pos, count, slot uint64) uint64 {
	if in >= limit || out >= limit || t.files[in].index == 0 || t.files[out].index == 0 {
		return badFD
	}
	src := &objects[t.files[in].index]
	dstIndex := t.files[out].index
	dst := &objects[dstIndex]
	if (src.flags|dst.flags)&pathOnly != 0 || src.flags&3 == 1 || dst.flags&3 == 0 {
		return badFD
	}
	if src.kind != regular || src.inode < ramBase || dst.kind != socketKind {
		return invalid
	}
	if src.revoked || dst.revoked {
		return ioError
	}
	shared := pos == ^uint64(0)
	if shared {
		pos = src.offset
	}
	if int64(pos) < 0 {
		return invalid
	}
	if count == 0 {
		return 0
	}
	if count > 64<<10 {
		count = 64 << 10
	}
	if count > p[3] {
		count = p[3]
	}
	if count > 0x7fffffffffffffff-pos {
		return ^uint64(74)
	}
	r := p.ram()
	if r == nil {
		return ioError
	}
	n := r.node(r.target(src.inode))
	if n == nil {
		return ioError
	}
	length := r.transfer(n, p, false, pos, 0, count)
	if int64(length) <= 0 {
		return length
	}
	var flags uint64
	if dst.flags&nonblock != 0 {
		flags = 0x40
	}
	sent := dst.sendStream(p, length, flags)
	if edgeSets[dstIndex] != 0 && (sent == wouldBlock || int64(sent) > 0) {
		dst.rearm(p, slot, dstIndex)
	}
	if int64(sent) <= 0 {
		return sent
	}
	if sent > length {
		return ioError
	}
	if shared {
		src.offset = pos + sent
	}
	src.notify(t.files[in].index, 1)
	dst.notify(dstIndex, 2)
	return sent
}
