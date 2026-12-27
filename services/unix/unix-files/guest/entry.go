// Package guest owns per-task file descriptors and shared open descriptions.
// The resident dispatcher serializes entries, including each append operation.
package guest

import "unsafe"

const (
	vfs        = 4
	terminal   = 10
	console    = 1
	regular    = 2
	directory  = 3
	pipe       = 4
	other      = 5
	limit      = 128
	closeExec  = 0x80000
	pathOnly   = 0x200000
	create     = 0x40
	exclusive  = 0x80
	truncate   = 0x200
	appendMode = 0x400
	nonblock   = 0x800
	atCWD      = ^uint64(99)

	noEntry        = ^uint64(1)
	ioError        = ^uint64(4)
	badFD          = ^uint64(8)
	fault          = ^uint64(13)
	busy           = ^uint64(15)
	exists         = ^uint64(16)
	notDir         = ^uint64(19)
	isDir          = ^uint64(20)
	invalid        = ^uint64(21)
	tableFull      = ^uint64(22)
	tooMany        = ^uint64(23)
	illegalSeek    = ^uint64(28)
	readOnly       = ^uint64(29)
	tooSmall       = ^uint64(33)
	tooLong        = ^uint64(35)
	notImplemented = ^uint64(37)
	loop           = ^uint64(39)
)

type page [512]uint64
type buffer [4 << 20]byte
type fd struct {
	index   uint16
	cloexec bool
}
type description struct {
	logical                                                                     uint32
	generation, refs, kind, inode, offset, flags, owner, parent, lock, pathNode uint64
	revoked                                                                     bool
}
type task struct {
	cwd, root uint64
	files     [limit]fd
	exe       [4096]byte
	exeLen    uint64
	argv      [4096]byte
	argcBytes uint64
	env       [4096]byte
	envBytes  uint64
}

var tasks [65]task

// Index zero is reserved for empty descriptors.
var objects [1 + 64*limit]description

func address(a uint64) unsafe.Pointer { return *(*unsafe.Pointer)(unsafe.Pointer(&a)) }
func (p *page) data() *buffer         { return (*buffer)(address(p[2])) }
func (p *page) fs(op, a, b, c, d uint64) uint64 {
	if (op >= 6 && op <= 14 || op == 17) && p.volumeFlags(a)&1 != 0 {
		return readOnly
	}
	if op == 10 || op == 11 {
		if (a >= ramBase) != (b >= ramBase) || isBound(a) != isBound(b) {
			return crossDevice
		}
	}
	if a >= ramBase {
		if op == 2 {
			op = 23
		}
		return p.ram().operate(p, op, a, b, c, d)
	}
	if a >= devNull {
		switch op {
		case 13:
			return p.updateDevice(a, b)
		case 9:
			if a == devRoot && b == 0 && p.data().matches(0, c, "log") {
				if p[28] != 0 {
					return ^uint64(12)
				}
				return p.syslogEndpoint(1)
			}
		case 4:
			p.synthetic(a)
			return 0
		case 5:
			return p.virtualEntry(a, b)
		case 3:
			return p.virtualLink(a, c)
		case 21, 22:
			return 0
		}
		return readOnly
	}
	alias := isBound(a)
	if alias {
		a &^= bound
		if op == 10 || op == 11 {
			b &^= bound
		}
	}
	if linkMount.target != 0 && (op == 9 || op == 11) {
		if a == linkMount.parent && call(p[0], vfs, 23, a, 0, c, 0) == linkMount.target {
			return busy
		}
		if op == 11 && b == linkMount.parent && c <= 255 && d <= 255 {
			buf := p.data()
			for j := uint64(0); j < c+d; j++ {
				saved[j] = buf[j]
			}
			for j := uint64(0); j < d; j++ {
				buf[j] = saved[c+j]
			}
			dest := call(p[0], vfs, 23, b, 0, d, 0)
			for j := uint64(0); j < c+d; j++ {
				buf[j] = saved[j]
			}
			if dest == linkMount.target {
				return busy
			}
		}
	}
	rc := call(p[0], vfs, op, a, b, c, d)
	if alias && (op == 7 || op == 23) && int64(rc) > 0 {
		rc |= bound
	}
	return rc
}

func (t *task) free(min uint64) uint64 {
	for i := min; i < limit; i++ {
		if t.files[i].index == 0 {
			return i
		}
	}
	return tooMany
}
func (t *task) install(num, kind, inode, flags, owner uint64) uint64 {
	for i := 1; i < len(objects); i++ {
		o := &objects[i]
		if o.refs == 0 && o.generation < (1<<48)-1 {
			edgeSets[i] = 0
			o.generation++
			o.logical = 0
			o.revoked = false
			o.refs = 1
			o.kind = kind
			o.inode = inode
			o.offset = 0
			o.flags = flags &^ (closeExec | create | exclusive | truncate | 0x100)
			o.owner = owner
			o.parent = 0
			if i < len(openNames) {
				openNames[i].n = 0
			}
			o.pathNode = 0
			o.lock = 0
			t.files[num].index = uint16(i)
			t.files[num].cloexec = flags&closeExec != 0
			return num
		}
	}
	return tableFull
}

// One backend hold per description regardless of duplication or fork.
// Each working directory needs its own hold because it can change separately.
func (p *page) reference(op, inode uint64) uint64 {
	if inode <= 2 || inode == (bound|2) || inode >= devNull && inode < ramBase {
		return 0
	}
	return p.fs(op, inode, 0, 0, 0)
}

func (t *task) move(p *page, node uint64) uint64 {
	if node == t.cwd {
		return 0
	}
	if rc := p.reference(21, node); int64(rc) < 0 {
		return rc
	}
	if rc := p.reference(22, t.cwd); int64(rc) < 0 {
		p.reference(22, node)
		return rc
	}
	t.cwd = node
	return 0
}

func (t *task) close(p *page, num uint64) uint64 {
	f := &t.files[num]
	if f.index == 0 {
		return 0
	}
	o := &objects[f.index]
	if rc := release(p, f.index); int64(rc) < 0 {
		return rc
	}
	if o.kind == regular {
		dropLocks(p[21], o.inode)
	}
	index := f.index
	f.index = 0
	f.cloexec = false
	if o.kind == ringKind && o.owner == p[21] && o.refs != 0 {
		// A foreign fork reference must not preserve the old owner slot
		// when its last local alias disappears.
		for i := range t.files {
			if t.files[i].index == index {
				return 0
			}
		}
		o.owner, o.offset = 0, 8
	}
	return 0
}

func release(p *page, index uint16) uint64 {
	o := &objects[index]
	if o.refs == 1 {
		var rc uint64

		if o.kind == notifyKind {
			q := &notifications[o.inode]
			for i := range q.watches {
				if q.watches[i].id != 0 {
					q.watches[i].forget()
				}
			}
			q.active = false
		} else if o.kind == pidKind || o.kind == ringKind {
			// Anonymous handles have no VFS reference.
		} else if o.kind == epollKind {
			pollSets[o.inode].active = false
		} else if o.pty() {
			rc = call(p[0], 10, 7, number(o.inode), o.side(), 0, 0)
		} else if o.kind == socketKind {
			if rc = o.discardRights(p); int64(rc) < 0 {
				return rc
			}
			if o.pathNode != 0 {
				if rc = p.reference(22, o.pathNode); int64(rc) < 0 {
					return rc
				}
				o.pathNode = 0
			}
			rc = p.socket(2, o.inode, 0, 0, 0)
			if rc == 0 {
				o.releaseAsync(p)
			}
		} else if o.kind == pipe {
			rc = p.closeStream(o.inode, o.pathNode, o.flags)
		} else {
			rc = p.reference(22, o.inode)
		}
		if int64(rc) < 0 {
			return rc
		}
		if o.kind == contextKind || o.kind == treeKind {
			mountContexts[o.parent] = mountContext{}
		}
		if o.kind == regular {
			dropLocks(ofdOwner(index), o.inode)
		}
		if o.flags&3 != 0 {
			o.notify(index, 8)
		} else {
			o.notify(index, 16)
		}
	}
	o.refs--
	if o.refs == 0 && delayedWatches != 0 && (o.kind == regular || o.kind == directory) {
		finishUnlink(o.inode, false)
	}
	return 0
}

func (t *task) dup(p *page, src, dest, flags, exact uint64) uint64 {
	if flags&^closeExec != 0 || exact > 1 {
		return invalid
	}
	if exact == 0 {
		if dest >= limit {
			return invalid
		}
		dest = t.free(dest)
		if dest == tooMany {
			return tooMany
		}
	} else {
		if dest >= limit {
			return badFD
		}
		if src == dest {
			return invalid
		}
		if rc := t.close(p, dest); int64(rc) < 0 {
			return rc
		}
	}
	index := t.files[src].index
	objects[index].refs++
	t.files[dest].index = index
	t.files[dest].cloexec = flags != 0
	return dest
}
func (t *task) fork(p *page, child uint64) uint64 {
	if child == 0 || child >= uint64(len(tasks)) {
		return invalid
	}
	dst := &tasks[child]
	if dst.cwd != 0 {
		return busy
	}
	if rc := p.reference(21, t.cwd); int64(rc) < 0 {
		return rc
	}
	if rc := p.reference(21, t.root); int64(rc) < 0 {
		p.reference(22, t.cwd)
		return rc
	}
	*dst = *t
	for i := 0; i < limit; i++ {
		if index := dst.files[i].index; index != 0 {
			objects[index].refs++
		}
	}
	return 0
}
func (t *task) control(p *page, num, cmd, arg uint64) uint64 {
	f := &t.files[num]
	o := &objects[f.index]
	switch cmd {
	case 0:
		return t.dup(p, num, arg, 0, 0)
	case 8, 9:
		return o.asyncControl(p, cmd, arg)
	case 1030:
		return t.dup(p, num, arg, closeExec, 0)
	case 1:
		if f.cloexec {
			return 1
		}
		return 0
	case 2:
		f.cloexec = arg&1 != 0
		return 0
	case 3:
		return o.flags
	case 4:
		if o.flags&pathOnly != 0 {
			return badFD
		}
		if (o.flags^arg)&asyncFlag != 0 {
			if rc := o.asyncControl(p, 4, arg&asyncFlag); rc != 0 {
				return rc
			}
		}
		const mask = appendMode | nonblock
		o.flags = o.flags&^mask | arg&mask
		return 0
	}
	return invalid
}

// Entry consumes words 4..7 as arguments. The dispatcher supplies the task
// slot in word 21. All descriptor operations share the same exclusive loan.
//
// Threads borrow exactly one table, including cwd and open file state.
// Only the group leader drops the table and its inode references.
var tableOwner [65]uint64

// A borrowed table belongs to the thread group. Keep its PID alongside
// the leader slot so /proc/self and PID-bound open files agree, even
// when another worker creates the thread. The resident header otherwise
// supplies the caller's TID. Neither value outlives the borrowed table.
var tablePID [65]uint64

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*page)(address(arg))
	if p[0] == 0 || p[2] == 0 || p[3] < 8192 || p[3] > 4<<20 || p[2] > ^uint64(0)-p[3] {
		return fault
	}
	slot := p[21]
	if slot == 0 || slot >= uint64(len(tasks)) {
		return invalid
	}
	// A scheduler recheck may run after the current slot has exited.
	// Never recreate either descriptor table on a cross-slot probe.
	recheck := op == 21 && p[6] != 0
	if recheck {
		slot = p[6]
		if slot >= uint64(len(tasks)) || p[7] == 0 {
			return invalid
		}
	}
	waiter := slot
	if op == 16 && opening[waiter].id != 0 {
		if rc := p.cancelFIFO(waiter); int64(rc) < 0 {
			return rc
		}
	}
	if owner := tableOwner[slot]; owner != 0 {
		if op == 16 {
			tableOwner[slot], tablePID[slot] = 0, 0
			return 0
		}
		if !recheck {
			p[21], p[22] = owner, tablePID[slot]
		}
		slot = owner
	}
	if op == 38 {
		target := p[4]
		if target < 2 || target >= uint64(len(tasks)) || target == slot || tasks[target].cwd != 0 || tableOwner[target] != 0 {
			return invalid
		}
		tableOwner[target], tablePID[target] = slot, p.pid()
		return 0
	}
	t := &tasks[slot]
	// A group can exit without ever using files. Close any residual
	// descriptions below, without importing a fresh volume or opening
	// three console descriptors just to immediately dispose of them.
	initialize := t.cwd == 0 && !recheck && op != 16
	if initialize && p[500] == nativeVolume {
		if rc := t.nativeRoot(p, slot); rc != 0 {
			return rc
		}
	} else if initialize {
		t.cwd, t.root = volumeRoot, volumeRoot
		for i := uint64(0); i < 3; i++ {
			t.install(i, console, devConsole, 2, slot)
		}
	}
	a, b, c, d := p[4], p[5], p[6], p[7]
	if op == 1 && c == 0 && a == 0 && d == 0 {
		if b == cancelFIFO {
			return p.cancelFIFO(waiter)
		}
		if b == resumeFIFO {
			return t.resumeFIFO(p, waiter)
		}
	}
	// Only the persona can select the controlling terminal. Ordinary ioctl
	// always passes d=0, even for a user-supplied TIOCVHANGUP.
	if op == 22 && d != 0 {
		if d != 1 || a != 0 || b != 0x5437 || c != 0 {
			return invalid
		}
		return p.hangupTerminal()
	}
	if op == 192 && p[500] == nativeVolume {
		if a >= limit || t.files[a].index == 0 {
			return 32
		}
		o := &objects[t.files[a].index]
		if o.revoked {
			return 32
		}
		if !(a < 3 && o.kind == console && o.inode == devConsole || o.kind == socketKind && o.owner == 2 && o.pathNode == 0) {
			return notImplemented
		}
		key := o.logicalOpen()
		if key == 0 {
			return ^uint64(74)
		}
		result := t.poll(p, a, b, waiter)
		if int64(result) < 0 {
			return result
		}
		return key<<32 | result&0xffffffff
	}
	if op == 191 && p[500] == nativeVolume {
		return p.controlState()
	}
	if op == 63 && p[500] == nativeVolume {
		return t.nativeTransfer(p, a, b, c, d, waiter)
	}
	if op == transferMethod {
		if a&spliceBit != 0 {
			return t.splice(p, a&^spliceBit, b, c, d)
		}
		return t.copyRange(p, a, b, c, d)
	}
	if op == 60 {
		return p.volumeStat(a)
	}
	if op == 43 {
		return p.reference(22, a)
	}
	if op == 46 && d != 0 {
		if d > 2 || c > p[3] || b > 1<<63-1-c {
			return invalid
		}
		if r := p.fs(4, a, 0, 0, 0); int64(r) < 0 {
			return r
		}
		size := p[10]
		if d == 1 {
			// Only the part below the current EOF belongs to the file.
			if b >= size {
				return 0
			}
			if c > size-b {
				c = size - b
			}
		} else {
			// Preallocate without overwriting existing data. No bytes
			// are copied into user memory, even on write-only fds.
			var old uint64
			if b < size {
				old = size - b
				if old > c {
					old = c
				}
				if r := p.fs(3, a, b, old, 0); r != old {
					if int64(r) < 0 {
						return r
					}
					return ioError
				}
			}
			data := p.data()
			for j := old; j < c; j++ {
				data[j] = 0
			}
		}
		r := p.fs(6, a, b, c, 0)
		if int64(r) > 0 {
			emit(a, 2, 0, &emptyName)
		}
		if int64(r) >= 0 && r != c {
			return noSpace
		}
		return r
	}
	if op >= 46 && op <= 57 || op == 42 {
		if op == 47 || op == 49 || op == 50 || op == 51 || op == 52 {
			return p.change(op-40, a, b, c, d)
		}
		rc := p.fs(op-40, a, b, c, d)
		if int64(rc) >= 0 {
			if op == 48 || op == 46 && rc > 0 {
				emit(a, 2, 0, &emptyName)
			}
			if op == 53 || op == 54 || op == 57 {
				emit(a, 4, 0, &emptyName)
			}
		}
		return rc
	}
	if op == 27 {
		if t.root != volumeRoot {
			return ^uint64(0)
		}
		if a == 457 || a == 458 {
			return p.queryMount(a, b, c, d)
		}
		return p.mount(a, b, c, d)
	}
	switch op {
	case 59:
		fd := t.signalFD(a, b, c, slot)
		if fd < limit {
			index := t.files[fd].index
			if edgeSets[index] != 0 {
				objects[index].rearm(p, waiter, index)
			}
		}
		return fd
	case 39:
		return t.pidfd(p, a, b)
	case 34:
		// Internal event creation/control tag. Linux rejects high eventfd flag bits.
		if b>>60 == 1 {
			return t.inotify(p, a, b&^notifyTag, c, d)
		}
		if b>>62 == 1 && c == 0 && d == 0 {
			return p.updateRing(slot, a, b&^(1<<62))
		}
		if a == 0 && b == 1<<63 && c == 0 && d == 0 {
			return t.ringFD(p, slot)
		}
		if c != 0 || d != 0 {
			return invalid
		}
		return t.eventfd(a, b, slot)
	case 35:
		return t.epollCreate(a, slot)
	case 26:
		return p.label(a, b, c)
	case 30:
		return t.attachSocket(p, a, b)
	case 1, 8, 9:
		return t.path(p, op, a, b, c, d, waiter)
	case 23:
		return t.path(p, op, a, 0, b, 0, waiter)
	case 20:
		return t.pipe2(p, a)
	case 21:
		// The suspended task may share a descriptor table. A recheck
		// must still match the same description and allocation generation.
		var key uint64
		if a < limit && t.files[a].index != 0 {
			i := t.files[a].index
			key = objects[i].generation<<16 | uint64(i)
		}
		if recheck && key != d {
			return 0x20
		}
		result := t.poll(p, a, b, waiter)
		p[8] = key
		return result
	case 29:
		if p[28] != 0 {
			return ^uint64(0)
		}
		return t.path(p, op, atCWD, 0, a, 0, waiter)
	case 12:
		return t.path(p, op, atCWD, 0, a, 0, waiter)
	case 13:
		return t.getcwd(p, a)
	case 14:
		return t.fork(p, a)
	case 15, 16:
		if op == 15 && a != 0 {
			if a >= 4096 {
				return tooLong
			}
			if b > p[3]-a || c > p[3]-a-b {
				return fault
			}
			t.exeLen = a
			if c > 4096 {
				c = 4096
			}
			t.envBytes = c
			for j := uint64(0); j < c; j++ {
				t.env[j] = p.data()[a+b+j]
			}
			if b > 4096 {
				b = 4096
			}
			t.argcBytes = b
			for i := uint64(0); i < b; i++ {
				t.argv[i] = p.data()[a+i]
			}

			for i := uint64(0); i < a; i++ {
				t.exe[i] = p.data()[i]
			}
		}
		for i := uint64(0); i < limit; i++ {
			if op == 15 {
				// Even a non-CLOEXEC alias loses its mapping at address-space commit.
				o := &objects[t.files[i].index]
				if o.kind == ringKind && o.owner == slot {
					o.owner, o.offset = 0, 8
				}
			}
			if op == 16 || t.files[i].cloexec {
				if rc := t.close(p, i); int64(rc) < 0 {
					return rc
				}
			}
		}
		if op == 16 {
			if rc := t.setRoot(p, 0); int64(rc) < 0 {
				return rc
			}
			if rc := t.move(p, 0); int64(rc) < 0 {
				return rc
			}
			t.exeLen = 0
			t.argcBytes = 0
			t.envBytes = 0
		}
		return 0
	}
	if a >= limit || t.files[a].index == 0 {
		return badFD
	}
	o := &objects[t.files[a].index]
	switch op {
	case 2:
		return t.close(p, a)
	case 3, 4, 18, 19:
		rc := o.transfer(p, op, b, c, d)
		if int64(rc) > 0 {
			if op == 4 || op == 19 {
				o.notify(t.files[a].index, 2)
			} else {
				o.notify(t.files[a].index, 1)
			}
		}
		if int64(rc) > 0 && o.kind == regular && (op == 4 || op == 19) {
			// Return the actual offset, including O_APPEND, so the
			// persona can refresh aliases from the same write loan.
			if op == 4 {
				p[8] = o.offset - rc
			} else if (d == 0x10 || d == 0 && o.flags&appendMode != 0) && o.stat(p) == 0 {
				p[8] = p[10] - rc
			} else {
				p[8] = c
			}
		}
		if (rc == wouldBlock || int64(rc) > 0) && edgeSets[t.files[a].index] != 0 {
			// A successful eventfd write notifies readers even if the
			// earlier value is still accumulated. Re-arm only the input
			// edge, preserving output readiness and one-shot disarming.
			var pulse uint16
			if o.kind == eventKind && op == 4 && rc == 8 {
				pulse = 1
			}
			o.rearmAfter(p, waiter, t.files[a].index, pulse)
		}
		return rc
	case 5:
		return o.seek(p, b, c)
	case 6:
		if o.kind == directory {
			if err := p.below(o.inode, t.root); int64(err) < 0 {
				return err
			}
		}
		return o.dents(p, b)
	case 7:
		return o.stat(p)
	case 10:
		return t.dup(p, a, b, c, d)
	case 11:
		return t.control(p, a, b, c)
	case 28:
		if o.kind != socketKind {
			return ^uint64(87)
		}
		rc := p.socket(10, o.inode, b, 0, 0)
		if rc == 0 && b != 0 {
			o.notifyReader(p)
		}
		if rc == 0 && b != 1 {
			return o.discardRights(p)
		}
		return rc
	case 58:
		return o.sendStream(p, b, c)
	case 44:
		return t.sendRight(p, o, b, c, d)
	case 45:
		return o.receiveRight(p, t, b, c, d)
	case 22:
		return o.ioctl(p, b, c)
	case 24:
		if o.kind != directory {
			return notDir
		}
		if err := p.below(o.inode, t.root); int64(err) < 0 {
			return err
		}
		if err := o.stat(p); int64(err) < 0 {
			return err
		}
		if !p.allowed(1) {
			return ^uint64(12)
		}
		return t.move(p, o.inode)
	case 25:
		if o.flags&pathOnly != 0 {
			return badFD
		}
		if o.kind != regular || o.flags&3 == 0 {
			return invalid
		}
		return o.stat(p)
	case 41:
		if b > 1 || o.flags&pathOnly != 0 {
			return badFD
		}
		if o.kind != regular || o.inode >= devNull && o.inode < ramBase {
			return ^uint64(18)
		}
		if o.flags&3 == 1 || b == 1 && o.flags&3 != 2 {
			return ^uint64(12)
		}
		writable := o.flags&3 == 2 && p.volumeFlags(o.inode)&1 == 0
		if b == 1 && !writable {
			return readOnly
		}
		if r := p.reference(21, o.inode); int64(r) < 0 {
			return r
		}
		p[8] = 0
		if writable {
			p[8] = 1
		}
		return o.inode
	case 40:
		if o.kind != pidKind {
			return badFD
		}
		return o.inode
	case 36:
		return t.epollCtl(p, o, b, c)
	case 37:
		if o.kind != epollKind || b == 0 {
			return invalid
		}
		return pollSets[o.inode].scan(p, waiter, b)
	case 32:
		return o.flock(b)
	case 33:
		return o.recordLock(p, b, t.files[a].index)
	case 61:
		return t.socketPath(p, o, b, c)
	case 31:
		if o.kind != socketKind {
			return ^uint64(87)
		}
		return o.inode
	case 17:
		if o.kind == ringKind {
			p[8], p[9] = o.generation<<16|uint64(t.files[a].index), o.inode
		}
		return o.kind
	}
	return notImplemented
}
