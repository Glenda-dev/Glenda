//go:build glendaguest

package guest

// Filter nodes are immutable once installed. Fork copies the head index;
// exec deliberately retains it. The dispatcher runs one task at a time,
// so scanning all live chains gives a stable snapshot for reclamation.
// Zero is the end-of-chain sentinel. Keep all 32 program IDs without
// reserving a 32 KiB program body for that sentinel.
var filters [32]filterProgram

func filterAt(id uint32) *filterProgram {
	return &filters[id-1]
}

var filterScratch [4096]uint16

func freeFilter() uint32 {
	var used [len(filters) + 1]bool
	for j := 1; j < len(tasks); j++ {
		if tasks[j].active {
			for k := tasks[j].filter; k != 0 && !used[k]; k = filterAt(k).previous {
				used[k] = true
			}
		}
	}
	for i := uint32(1); i <= uint32(len(filters)); i++ {
		if !used[i] {
			return i
		}
	}
	return 0
}

func (p *page) seccomp(t *task, op, flags, arg uint64) int64 {
	if op == 2 && flags == 0 { // SECCOMP_GET_ACTION_AVAIL
		if p.copyin(arg, 0, 4) < 0 {
			return -14
		}
		switch uint32(p.word(0)) {
		case scKillProcess, scKillThread, scTrap, scErrno, scTrace, scLog, scAllow:
			return 0
		}
		return -95
	}
	if op != 1 || flags&^uint64(1) != 0 {
		return -22
	}
	if !t.noNewPrivs && (t.euid != 0 || t.capBound&(1<<21) == 0) {
		return -13
	}
	if p.copyin(arg, 0, 16) < 0 {
		return -14
	}
	n, code := uint32(uint16(p.word(0))), p.word(8)
	if n == 0 || n > 4096 {
		return -22
	}
	cost := n
	for i := t.filter; i != 0; i = filterAt(i).previous {
		cost += filterAt(i).count + 4
	}
	if cost > 32768 {
		return -12
	}
	id := freeFilter()
	if id == 0 {
		return -12
	}
	if p.copyin(code, 0, uint64(n)*8) < 0 {
		return -14
	}
	program := filterAt(id)
	program.count, program.previous = n, t.filter
	for i := uint32(0); i < n; i++ {
		program.code[i] = p.word(uint64(i) * 8)
	}
	if !program.valid(&filterScratch) {
		return -22
	}
	if flags == 1 {
		// Check every sibling before changing any filter or privilege bit.
		for i := 1; i < len(tasks); i++ {
			other := &tasks[i]
			if !other.active || other.exiting || other.shared() != t.shared() {
				continue
			}
			head := t.filter
			for head != 0 && head != other.filter {
				head = filterAt(head).previous
			}
			if head != other.filter {
				if p.proc(18, uint64(i), 0, 0, 0) < 0 {
					return -3
				}
				return int64(p[8])
			}
		}
		// Readers may be executing a previously admitted operation. Retire
		// those descriptors before making a sibling filter effective.
		if p.parallelActive() && p.core(20, 13, 0, 0, 0) != 0 {
			return -5
		}
		for i := 1; i < len(tasks); i++ {
			other := &tasks[i]
			if other.active && !other.exiting && other.shared() == t.shared() {
				other.filter = id
				other.noNewPrivs = other.noNewPrivs || t.noNewPrivs
			}
		}
	} else {
		t.filter = id
	}
	return 0
}

type syscallTrap struct {
	call, data uint64
}

// Linux siginfo_t has the same SIGSYS fields on these three 64-bit ABIs.
func (p *page) syscallInfo(off uint64, info *syscallTrap) {
	p.set(off, 31|info.data<<32)
	p.set(off+8, 1) // SYS_SECCOMP
	p.set(off+16, p[64])
	p.set(off+24, info.call)
}

// This hook runs on the original register file, before ABI translation,
// privileged entry points and the exit/exit_group fast paths.
func (p *page) filterCall(t *task, nr uint64) (uint64, bool) {
	i := p.argreg()
	input := seccompData{
		uint64(uint32(nr)) | (0xc0000000|p[1])<<32, p[64],
		p[i], p[i+1], p[i+2], p[i+3], p[i+4], p[i+5],
	}
	if p[1] == 62 {
		input[2], input[3], input[4], input[5], input[6], input[7] = p[xDI], p[xSI], p[xDX], p[x10], p[x8], p[x9]
	}
	result := uint32(scAllow)
	for k := t.filter; k != 0; k = filterAt(k).previous {
		result = combineFilter(result, filterAt(k).run(&input))
	}
	action, data := result&scAction, uint64(result&0xffff)
	if action == scAllow {
		return 0, false
	}
	if action == scLog {
		p.core(11, 1015, nr, p[1], p[22])
		return 0, false
	}
	if t.blocked {
		p.abandonWait(t)
		t.restoreMask()
		t.futexAddr, t.waitnr, t.deadline, t.blocked = 0, 0, 0, false
	}
	switch action {
	case scKillThread:
		return p.exitOne(t, 31), true
	case scTrap:
		if t.sigmask&(1<<30) != 0 || t.shared().actions[31][0] < 2 {
			return p.exit(t, 31), true
		}
		info := syscallTrap{input[0], data}
		return p.signalFrame(t, 31, 0, 0, &info), true
	case scErrno:
		if data > 4095 {
			data = 4095
		}
	case scTrace, scNotify:
		// No ptracer or notification listener exists in this profile.
		data = 38
	default:
		return p.exit(t, 31), true
	}
	p[i] = -data
	if traceAll || data == 38 {
		p.trace(nr, input[2], input[3], p[i])
	}
	return p.signals(t), true
}
