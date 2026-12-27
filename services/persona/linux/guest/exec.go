//go:build glendaguest

package guest

import "unsafe"

// Only one synchronous exec request can own these bounded buffers.
var executable, execName [4096]byte
var arguments [argArea]byte

const initEnv = "HOME=/root\x00PATH=/sbin:/usr/sbin:/bin:/usr/bin\x00TERM=vt100\x00USER=root\x00SHELL=/bin/sh\x00"

func (p *page) initial() int64 {
	// init= is an explicit boot request, so failure must not silently
	// launch a different program. Do not interpret the path as shell text.
	size := p.core(20, 7, 0, 0, 0)
	if size < 0 || size > 255 {
		return -22
	}
	if size > 0 {
		shell := size == 7
		for i := int64(0); i < size; i++ {
			c := p.get(uint64(i))
			shell = shell && c == "/bin/sh"[i]
			executable[i], arguments[i] = c, c
		}
		if shell {
			return p.start("/bin/sh", "/bin/sh\x00-i\x00"+initEnv, 2)
		}
		arguments[size] = 0
		for i := 0; i < len(initEnv); i++ {
			arguments[int(size)+1+i] = initEnv[i]
		}
		var unreadable uint64
		return p.load(uint64(size), uint64(size)+1+uint64(len(initEnv)), 1, 5, imageSource{dir: atCwd}, &unreadable)
	}
	const selectInit = "/etc/glenda.boot"
	p.text(0, selectInit)
	n := p.call(4, 19, 2, 0, uint64(len(selectInit)), 0)
	if n != -2 {
		// Preserve the explicitly selected, root-owned init used by
		// boot-to-boot acceptance. Treat malformed selectors as errors.
		if n != 5 || p[11] != 0 || p[9]&0022 != 0 || p.get(0) != 'i' || p.get(1) != 'n' || p.get(2) != 'i' || p.get(3) != 't' || p.get(4) != '\n' {
			return -22
		}
		return p.start("/sbin/init", "/sbin/init\x00"+initEnv, 1)
	}
	// The distribution's init is PID 1 on a normal disk. Only fall
	// through on absent programs. A damaged init must fail closed.
	if rc := p.start("/sbin/init", "/sbin/init\x00"+initEnv, 1); rc != -2 {
		return rc
	}
	if rc := p.start("/etc/init", "/etc/init\x00"+initEnv, 1); rc != -2 {
		return rc
	}
	if rc := p.start("/bin/init", "/bin/init\x00"+initEnv, 1); rc != -2 {
		return rc
	}
	return p.start("/bin/sh", "/bin/sh\x00-i\x00"+initEnv, 2)
}

func (p *page) start(name, blob string, argc uint64) int64 {
	for i := 0; i < len(name); i++ {
		executable[i] = name[i]
	}
	for i := 0; i < len(blob); i++ {
		arguments[i] = blob[i]
	}
	var unreadable uint64
	return p.load(uint64(len(name)), uint64(len(blob)), argc, 5, imageSource{dir: atCwd}, &unreadable)
}

// Only the initial lookup uses the execveat descriptor. PT_INTERP and
// shebang interpreters are independent pathname lookups.
type imageSource struct {
	dir, flags, skip uint64
	closeOnExec      bool
}

func (p *page) execveat(t *task, dir, pathname, argv, envp, flags uint64) int64 {
	if flags & ^uint64(fsEmptyPath|fsNoFollow) != 0 {
		return -22
	}
	if t.leader != 0 {
		return -95
	}
	n := p.path(pathname)
	if n < 0 {
		return n
	}
	if n == 0 && flags&fsEmptyPath == 0 {
		return -2
	}
	src := imageSource{dir: uint64(int64(int32(dir))), flags: flags}
	if n != 0 && p.get(0) == '/' {
		src.dir = atCwd
	}
	if src.dir != atCwd {
		// Linux exposes the synthetic name to the program, but loads the
		// inode directly. A renamed or unlinked ELF can still be executed.
		const prefix = "/dev/fd/"
		for i := 0; i < len(prefix); i++ {
			executable[i] = prefix[i]
		}
		src.skip = uint64(len(prefix))
		var digits [10]byte
		k := len(digits)
		for value := uint32(dir); ; value /= 10 {
			k--
			digits[k] = byte(value%10) + '0'
			if value < 10 {
				break
			}
		}
		for ; k < len(digits); k++ {
			executable[src.skip] = digits[k]
			src.skip++
		}
		if n != 0 {
			executable[src.skip] = '/'
			src.skip++
		}
		if src.skip+uint64(n) >= uint64(len(executable)) {
			return -36
		}
	}
	for i := uint64(0); i < uint64(n); i++ {
		executable[src.skip+i] = p.get(i)
	}
	if src.dir != atCwd {
		fdFlags := p.files(11, src.dir, 1, 0, 0)
		if fdFlags < 0 {
			return fdFlags
		}
		src.closeOnExec = fdFlags&1 != 0
	}
	var total, argc, envc uint64
	for pass := 0; pass < 2; pass++ {
		vec := argv
		if pass == 1 {
			vec = envp
		}
		for j := uint64(0); vec != 0; j++ {
			if j >= 8192 {
				return -7
			}
			if p.copyin(vec+j*8, 0, 8) < 0 {
				return -14
			}
			src := p.word(0)
			if src == 0 {
				break
			}
			// Linux bounds each argument and environment string separately
			// from pathnames. A single Kbuild sh -c command can exceed 4 KiB.
			size := p.cstring(src, min(32*elfPage, argArea-total), -7)
			if size < 0 {
				return size
			}
			for i := uint64(0); i <= uint64(size); i++ {
				arguments[total+i] = p.get(i)
			}
			total += uint64(size) + 1
			if pass == 0 {
				argc++
			} else {
				envc++
			}
		}
		if argc == 0 {
			arguments[0] = 0
			total = 1
			argc = 1
		}
	}
	// Write back while the old root is selected. Retain the mappings until
	// commit so a failed exec can roll back without losing any inode pins.
	if r := p.syncViews(p[21], 0, userLimit); r < 0 {
		return r
	}
	if r := p.core(14, 0, 0, 0, 0); r < 0 {
		return r
	}
	var unreadable uint64
	if r := p.load(src.skip+uint64(n), total, argc, envc, src, &unreadable); r < 0 {
		if p.core(15, 0, 0, 0, 0) < 0 {
			return -5
		}
		return r
	}
	if p.core(15, 1, 0, 0, 0) < 0 {
		return -5
	}
	t.rseq = rseqState{}
	t.privateBarrier = false
	p.dropAIO(p[21], aioExec)
	if p.cutViews(p[21], 0, userLimit) < 0 || !p.dropSiblings() {
		return -5
	}
	if p.proc(15, unreadable, 0, 0, 0) < 0 {
		return -5
	}
	for i := 1; i <= 64; i++ {
		if t.actions[i][0] != 1 {
			t.actions[i] = [4]uint64{}
		}
	}
	t.setTid, t.clearTid, t.tid, t.robust, t.altStack, t.altSize = 0, 0, 0, 0, 0, 0
	t.replace = true
	setVforkParent(p[21], 0)
	return 0
}

func round(n uint64) uint64 { return (n + 4095) &^ 4095 }

func (p *page) install(elf *ELF, ino, prefix uint64) int64 {
	// The VFS loan is also the exec scratch buffer. Save the interpreter
	// across the reads below and restore it before the next pathname lookup.
	var path [4096]byte
	resident := true
	// Alpine patchelf may place PT_INTERP after the last data segment.
	if elf.InterpLen != 0 && elf.InterpOffset+elf.InterpLen+1 > prefix {
		n := elf.InterpLen + 1
		if r := p.call(4, 3, ino, elf.InterpOffset, n, 0); r != int64(n) {
			if r < 0 {
				return r
			}
			return -5
		}
		if !elfAt(uintptr(p[2])).interpreter(0, n) {
			return -8
		}
		elf.InterpOffset = 0
		resident = false
	}
	for j := uint64(0); j < elf.InterpLen; j++ {
		path[j] = p.get(elf.InterpOffset + j)
	}
	for i := uint64(0); i < elf.Count; i++ {
		s := &elf.Loads[i]
		first, delta := s.Vaddr&^4095, s.Vaddr&4095
		size := round(s.Memsz + delta)
		if r := p.core(1, first, size, 3, 0); r < 0 {
			return r
		}
		if s.Filesz != 0 {
			for copied, left := uint64(0), s.Filesz+delta; left > 0; {
				off := s.Offset - delta + copied
				chunk := left
				if resident && off < prefix {
					if chunk > prefix-off {
						chunk = prefix - off
					}
				} else {
					resident = false
					if chunk > p[3] {
						chunk = p[3]
					}
					if r := p.call(4, 3, ino, off, chunk, 0); r != int64(chunk) {
						if r < 0 {
							return r
						}
						return -5
					}
					off = 0
				}
				if p.copyout(first+copied, off, chunk) < 0 {
					return -14
				}
				copied += chunk
				left -= chunk
			}
		}
		if r := p.core(3, first, size, s.Prot, 1); r < 0 {
			return r
		}
	}
	for j := uint64(0); j < elf.InterpLen; j++ {
		p.put(elf.InterpOffset+j, path[j])
	}
	return 0
}

// Resolve relative paths against the selected directory. No descriptor, file
// offset, or old address-space mapping is consumed by a failed exec.
func (p *page) image(nameLen, bias uint64, elf *ELF, src imageSource, unreadable *uint64) int64 {
	if r := p.files(8, src.dir, src.flags|fsReachable, nameLen, 0); r < 0 {
		return r
	}
	if p[9]&0170000 == 0120000 {
		return -40
	}
	if p[9]&0170000 != 0100000 || !p.fsPermission(1, true) {
		return -13
	}
	// Accumulate across the script, executable and ELF interpreter. Change
	// the process-wide policy only after the new address space commits.
	if !p.fsPermission(4, true) {
		*unreadable = 1
	}
	ino, n := p[8], p[10]
	prefix := n
	if prefix > p[3] {
		prefix = p[3]
	}
	if prefix == 0 {
		return -8
	}
	if r := p.call(4, 3, ino, 0, prefix, 0); r != int64(prefix) {
		if r < 0 {
			return r
		}
		return -5
	}
	if n >= 2 && p.get(0) == '#' && p.get(1) == '!' {
		return -86
	}
	if r := planPrefix(uintptr(p[2]), prefix, n, p[1], bias, elf); r < 0 {
		return r
	}
	return p.install(elf, ino, prefix)
}

// Supply the shebang interpreter with its optional single argument, the
// script path, then the original argument vector after argv[0].
func (p *page) script(nameLen, blobLen uint64) (uint64, uint64, int64) {
	end := uint64(2)
	for end < p[10] && end < 256 && p.get(end) != '\n' && p.get(end) != 0 {
		end++
	}
	if end >= 256 {
		return 0, 0, -8
	}
	for end > 2 && (p.get(end-1) == ' ' || p.get(end-1) == '\t') {
		end--
	}
	start := uint64(2)
	for start < end && (p.get(start) == ' ' || p.get(start) == '\t') {
		start++
	}
	j := start
	for j < end && p.get(j) != ' ' && p.get(j) != '\t' {
		j++
	}
	if j == start {
		return 0, 0, -8
	}
	k := j
	for k < end && (p.get(k) == ' ' || p.get(k) == '\t') {
		k++
	}
	length := j - start
	count := int64(1)
	prefix := length + 1 + nameLen + 1
	if k < end {
		prefix += end - k + 1
		count++
	}
	prev := uint64(0)
	for prev < blobLen && arguments[prev] != 0 {
		prev++
	}
	prev++
	total := blobLen - prev + prefix
	if total > argArea {
		return 0, 0, -7
	}
	if prefix >= prev {
		for i := blobLen; i > prev; i-- {
			arguments[prefix+i-prev-1] = arguments[i-1]
		}
	} else {
		for i := prev; i < blobLen; i++ {
			arguments[prefix+i-prev] = arguments[i]
		}
	}
	for i := uint64(0); i < nameLen; i++ {
		arguments[prefix-nameLen-1+i] = executable[i]
	}
	arguments[prefix-1] = 0
	for i := uint64(0); i < length; i++ {
		arguments[i] = p.get(start + i)
		executable[i] = arguments[i]
	}
	arguments[length] = 0
	if k < end {
		for i := k; i < end; i++ {
			arguments[length+1+i-k] = p.get(i)
		}
		arguments[length+1+end-k] = 0
	}
	return length, total, count
}

func (p *page) load(nameLen, blobLen, argc, envc uint64, src imageSource, unreadable *uint64) int64 {
	original := nameLen
	for i := uint64(0); i < original; i++ {
		execName[i] = executable[i]
	}
	t := &tasks[p[21]]
	var program, interp ELF
	for depth := 0; ; depth++ {
		if depth > 4 {
			return -40
		}
		for i := src.skip; i < nameLen; i++ {
			p.put(i-src.skip, executable[i])
		}
		r := p.image(nameLen-src.skip, 0x400000, &program, src, unreadable)
		if r == 0 {
			break
		}
		if r != -86 {
			return r
		}
		if src.closeOnExec {
			return -2 // the interpreter would lose access to its script
		}
		src = imageSource{dir: atCwd}
		nameLen, blobLen, r = p.script(nameLen, blobLen)
		if r < 0 {
			return r
		}
		argc += uint64(r)
	}
	entry := program.Entry
	var loader *ELF
	if program.InterpLen > 0 {
		for i := uint64(0); i < program.InterpLen; i++ {
			p.put(i, p.get(program.InterpOffset+i))
		}
		if p[21] == 1 {
			p.core(25, program.InterpLen, 0, 2, 0)
		}
		if r := p.image(program.InterpLen, 0x40000000, &interp, imageSource{dir: atCwd}, unreadable); r < 0 {
			return r
		}
		entry = interp.Entry
		loader = &interp
	}
	cfg := StackConfig{ExecName: uintptr(unsafe.Pointer(&execName[0])), Blob: uintptr(unsafe.Pointer(&arguments[0])), ExecLen: original, BlobLen: blobLen, Argc: argc, Envc: envc, UID: t.uid, EUID: t.euid, GID: t.gid, EGID: t.egid}
	if p[1] == 62 {
		cfg.HWCap = 0x07000001 // baseline FPU, FXSR, SSE, SSE2
	} else if p[1] == 183 {
		cfg.HWCap = 3
	} else if p[1] == 258 {
		cfg.HWCap = 1 | 2 | 4 | 8 | 16 // CPUCFG, LAM, UAL, FPU and LSX
		if p[255] != 0 {
			cfg.HWCap |= 32 // LASX is usable only with full register preservation.
		}
	} else {
		cfg.HWCap = 0x112d
	}
	if p.core(10, 0, 16, 0, 0) != 16 {
		return -5
	}
	for i := uint64(0); i < 16; i++ {
		cfg.Random[i] = p.get(i)
	}
	sp := BuildStack(uintptr(p[2]), argArea, stackTop, &program, loader, &cfg)
	if sp < 0 {
		return sp
	}
	if r := p.core(24, stackTop-stackSize, stackSize, 0, 0); r < 0 {
		return r
	}
	// The omitted prefix is already zero. Materialize just the
	// initial stack records and argument bytes, not the reserved range.
	used := stackTop - uint64(sp)
	if p[21] == 1 {
		aux := argArea - used + 8*(argc+envc+3)
		for j := uint64(0); j < 20; j++ {
			p.core(11, 1020, p.word(aux+j*16), p.word(aux+j*16+8), 0)
		}
	}
	if p.copyout(uint64(sp), argArea-used, used) < 0 {
		return -14
	}
	for i := uint64(0); i < nameLen; i++ {
		p.put(i, executable[i])
	}
	if r := p.trampoline(); r < 0 {
		return r
	}
	var argvLen, args uint64
	for i := uint64(0); i < nameLen; i++ {
		p.put(i, executable[i])
	}
	for i := uint64(0); i < blobLen; i++ {
		p.put(nameLen+i, arguments[i])
		if arguments[i] == 0 {
			args++
			if args == argc {
				argvLen = i + 1
			}
		}
	}
	if traceAll || p[21] == 1 {
		kind := uint64(0)
		// Emit a runlevel only for OpenRC, never arbitrary arguments.
		const rc = "/sbin/openrc"
		if nameLen == uint64(len(rc)) {
			kind = 1
			for j := 0; j < len(rc); j++ {
				if executable[j] != rc[j] {
					kind = 0
				}
			}
		}
		var trace uint64
		if traceAll {
			trace = 1
		}
		p.core(25, nameLen, argvLen, kind, trace)
	}
	if r := p.files(15, nameLen, argvLen, blobLen-argvLen, 0); r < 0 {
		return r
	}
	t.name = [16]byte{}
	start := uint64(0)
	for j := uint64(0); j < nameLen; j++ {
		if executable[j] == '/' {
			start = j + 1
		}
	}
	for j := uint64(0); j < 15 && start+j < nameLen; j++ {
		t.name[j] = executable[start+j]
	}
	t.brk, t.mmap, t.started = heapStart, mmapStart, false
	for i := 32; i <= 132; i++ {
		p[i] = 0
	}
	p[64] = entry
	p[p.spreg()] = uint64(sp)
	if p[1] == 62 {
		p[66] = 0x202
		for i := 256; i < 288; i++ {
			p[i] = 0
		}
	} else if p[1] == 258 {
		for i := 256; i < 320; i++ {
			p[i] = 0
		}
	}
	p.trace(1001, program.Entry, entry, uint64(sp))
	p.trace(1002, program.PHDR, program.PHNum, interp.Base)
	return 0
}
