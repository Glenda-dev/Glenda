package guest

import "unsafe"

// The kernel owns the authenticated read-only image bytes. Decode only the
// header of a slice already validated by the loader, never a user address.
func imageHeader(base, size, bias uint64, p *[32]uint64, main bool) bool {
	if base == 0 || size < 64 || base > ^uint64(0)-size {
		return false
	}
	// A FatELF member in a newc archive may be only four-byte aligned.
	raw := (*[64]byte)(residentPtr(base))
	var header [8]uint64
	for i := 0; i < 64; i++ {
		header[i/8] |= uint64(raw[i]) << uint(8*(i%8))
	}
	machine := uint16(header[2] >> 16)
	kind := uint16(3) // ET_DYN
	if main && p[27] == 0 && p[28] == 0 {
		// The signed musl-static-v1 deployment was admitted only after
		// validating the PHDR VA against this fixed ET_EXEC link address.
		kind = 2
	}
	if header[0]&0xffffffffffffff != 0x010102464c457f || uint16(header[2]) != kind || (machine != 183 && machine != 62 && machine != 243 && machine != 258) {
		return false
	}
	entry, off, count := header[3], header[4], header[7]&65535
	if off < 64 || off > size || count == 0 || uint16(header[6]>>48) != 56 || count > (size-off)/56 ||
		off > ^uint64(0)-bias || entry > ^uint64(0)-bias {
		return false
	}
	if main {
		p[19], p[23] = bias+off, count
		if kind == 2 {
			p[18], p[20], p[21], p[22], p[24] = 0, entry, 0, 0, 0
		} else {
			p[24], p[18], p[20] = uint64(machine), bias, bias+entry
		}
	} else {
		if p[24] != uint64(machine) {
			return false
		}
		p[24] = 0
		p[21], p[22] = bias, bias+off
		p[23] |= count << 32
	}
	return true
}

func runtimeRequest(p *[32]uint64) {
	if p[4] == 1 && p[5] == 8 {
		switch p[6] {
		case 1:
			if !imageHeader(p[25], p[26], 0x400000, p, true) || (p[27] != 0 || p[28] != 0) && !imageHeader(p[27], p[28], 0x2000000, p, false) {
				for i := 17; i < 25; i++ {
					p[i] = 0
				}
				p[14] = 10
				return
			}
			p[17], p[16] = p[3], 64
			return
		case 2:
			if p[2] != 1 {
				r := call(p[0], 0, 17, p[2], uint64(uintptr(unsafe.Pointer(&p[17]))), 1, 0)
				if r == 0 {
					p[16] = 64
				} else {
					p[14] = runtimeFailure(r)
				}
				return
			}
			if p[2] > 0x3ffffffe || p[29] == 0 || p[30] == 0 {
				p[14] = 3
				return
			}
			p[17], p[18] = p[2], p[2]
			p[21], p[22] = p[29], p[30]
			p[23], p[24] = 0x3600000, 0x200000
			p[16] = 64
			return
		}
	}
	if p[6] == 2 && p[4] == 5 && p[5] == 16 {
		r := call(p[0], 0, 17, p[7], uint64(uintptr(unsafe.Pointer(&p[17]))), 0, 0)
		if r == 0 {
			p[16] = 24
		} else {
			p[14] = runtimeFailure(r)
		}
		return
	}
	runtimeRecorded(p)
}

// Mutation receipts are retained in the authenticated client epoch. Exhaustion
// closes admission rather than reusing a sequence or losing an earlier reply.
type runtimeReceipt struct {
	task, owner, image, epoch, sequence, op, size uint64
	pinned                                        bool
	request                                       [8]uint64
	result                                        [11]uint64
	name                                          [255]byte
}

var runtimeHistory [512]runtimeReceipt

// An authenticated image has one operation sequence shared by all threads.
// Only a contiguous prefix can be forgotten. A hole, a live join or an
// unacknowledged Port claim cannot be evicted by later successful calls.
type receiptFloor struct{ image, epoch, through uint64 }

var receiptFloors [65]receiptFloor

// depart runs after the execution right and any pending result references
// have retired. Keep the sequence for duplicate rejection. Do not make a
// dead owner's Port answer available to a new occupant of the same slot.
func depart(record [4]uint64) uint64 {
	task, owner, image, client := record[0], record[1], record[2], record[3]
	if task == 0 || task > 64 || owner == 0 || owner > 0x3ffffffe || image == 0 || image >= 1<<56 || client != ((task-1)<<56|image) {
		return 1
	}
	floor := receiptFloors[task]
	if image < floor.image || (image == floor.image && client != floor.epoch) {
		return 1
	}
	for i := range runtimeHistory {
		h := &runtimeHistory[i]
		if h.pinned && h.task == task && h.owner == owner && h.image == image && h.epoch == client {
			h.pinned = false
			h.result = [11]uint64{3}
		}
	}
	return 0
}

func reserveReceipt(p *[32]uint64) int {
	victim := len(runtimeHistory)
	for i := range runtimeHistory {
		h := &runtimeHistory[i]
		if h.task == 0 || h.task >= 65 || h.pinned || h.op == 0 {
			continue
		}
		floor := &receiptFloors[h.task]
		if h.task == p[1] && (h.image != p[3] || h.epoch != p[7]) {
			return i
		}
		if h.image == floor.image && h.epoch == floor.epoch && h.sequence == floor.through+1 {
			victim = i
			if h.task == p[1] {
				break
			}
		}
	}
	if victim != len(runtimeHistory) {
		h := &runtimeHistory[victim]
		receiptFloors[h.task].through = h.sequence
	}
	return victim
}

func acknowledgeClaim(p *[32]uint64, claim uint64) {
	if claim == 0 {
		return
	}
	var epoch, seq uint64
	for i := range runtimeHistory {
		h := &runtimeHistory[i]
		if h.pinned && h.task == p[1] && h.image == p[3] && h.epoch == p[31] && h.request[0] == p[6] && h.op == 1 && h.result[3] == claim {
			h.pinned = false
			epoch, seq = h.result[5], h.result[6]
			break
		}
	}
	if seq == 0 {
		return
	}
	for i := range runtimeHistory {
		h := &runtimeHistory[i]
		if h.pinned && h.task == p[1] && h.image == p[3] && h.epoch == epoch && h.sequence == seq && h.request[0] == 2 && h.op == 6 && h.request[3] == p[6] {
			h.pinned = false
			return
		}
	}
}

var runtimeName [255]byte
var loadSerial uint64
var currentLoad [65]uint64
var loadImage [65]uint64

func runtimeFailure(r uint64) uint64 {
	switch int64(r) {
	case -22:
		return 1
	case -1, -13:
		return 2
	case -116:
		return 3
	case -12, -28:
		return 5
	case -32:
		return 6
	case -16:
		return 7
	case -11:
		return 8
	case -2:
		return 9
	case -8:
		return 10
	case -17:
		return 11
	case -35:
		return 12
	}
	return 4
}
func runtimeRecorded(p *[32]uint64) {
	op, task := p[4], p[1]
	if task >= 65 || p[31] == 0 || p[7] != p[31] || p[8] == 0 {
		p[14] = 2
		return
	}
	var nameLen uint64
	if p[6] == 1 && op == 3 {
		nameLen = narrow(p, 32)
		off := scalar(p, 44)
		if p[5] != 52 || nameLen == 0 || nameLen > 255 || scalar(p, 36) != 7 || off > 0x1000000-nameLen {
			p[14] = 1
			return
		}
		if call(p[0], 0, 1, 0x4000000+off, uint64(uintptr(unsafe.Pointer(&runtimeName))), nameLen, 0) != 0 {
			p[14] = 2
			return
		}
		for i := uint64(0); i < nameLen; i++ {
			if runtimeName[i] == 0 {
				p[14] = 1
				return
			}
		}
	}
	free := len(runtimeHistory)
	for i := range runtimeHistory {
		h := &runtimeHistory[i]
		if h.epoch == 0 {
			free = i
			continue
		}
		if h.task != task || h.image != p[3] || h.epoch != p[7] || h.sequence != p[8] {
			continue
		}
		if h.owner != p[2] || h.op != op || h.size != p[5] {
			p[14] = 11
			return
		}
		for j := range h.request {
			if h.request[j] != p[6+j] {
				p[14] = 11
				return
			}
		}
		for j := uint64(0); j < nameLen; j++ {
			if runtimeName[j] != h.name[j] {
				p[14] = 11
				return
			}
		}
		for j := range h.result {
			p[14+j] = h.result[j]
		}
		return
	}
	floor := &receiptFloors[task]
	if floor.image != p[3] || floor.epoch != p[7] {
		*floor = receiptFloor{image: p[3], epoch: p[7]}
	}
	if p[8] <= floor.through {
		p[14] = 3
		return
	}
	if free == len(runtimeHistory) {
		free = reserveReceipt(p)
	}
	if free == len(runtimeHistory) {
		p[14] = 5
		return
	}
	h := &runtimeHistory[free]
	h.pinned = false
	h.task, h.owner, h.image, h.epoch, h.sequence, h.op, h.size = task, p[2], p[3], p[7], p[8], op, p[5]
	for j := range h.request {
		h.request[j] = p[6+j]
	}
	for j := uint64(0); j < nameLen; j++ {
		h.name[j] = runtimeName[j]
	}
	switch p[6] {
	case 1:
		imageMutation(p, nameLen)
	case 2:
		threadMutation(p)
	case 15:
		portRequest(p)
	case 10:
		switch {
		case op == 2 && p[5] == 24:
			r := call(p[0], 0, 28, uint64(uintptr(unsafe.Pointer(&p[17]))), 32, 0, 0)
			if r != 0 {
				p[14] = runtimeFailure(r)
			} else {
				p[16] = 32
			}
		case op == 3 && p[5] == 32 && p[9] != 0:
			if r := call(p[0], 0, 27, p[9], 0, 0, 0); r != 0 {
				p[14] = runtimeFailure(r)
			}
		default:
			p[14] = 4
		}
	default:
		if p[6] >= 0x10000 {
			portRequest(p)
		} else {
			p[14] = 4
		}
	}
	if p[14] != 0 {
		for i := 15; i < 25; i++ {
			p[i] = 0
		}
	}
	h.pinned = p[14] == 0 && ((p[6] == 2 && op == 6) || (p[6] >= 0x10000 && op == 1))
	for j := range h.result {
		h.result[j] = p[14+j]
	}
}
func imageMutation(p *[32]uint64, nameLen uint64) {
	op, task, load := p[4], p[1], p[9]
	if op != 3 && p[5] != 32 {
		p[14] = 1
		return
	}
	if op == 2 {
		if load != p[3] {
			p[14] = 3
			return
		}
		if currentLoad[task] != 0 {
			p[14] = 7
			return
		}
		if loadSerial == ^uint64(0) {
			p[14] = 5
			return
		}
		loadSerial++
		currentLoad[task], loadImage[task], p[15] = loadSerial, p[3], loadSerial
		return
	}
	if load == 0 || currentLoad[task] != load || loadImage[task] != p[3] {
		p[14] = 3
		return
	}
	var rc uint64
	switch op {
	case 3:
		rc = call(p[0], 0, 10, load, uint64(uintptr(unsafe.Pointer(&runtimeName))), nameLen, uint64(uintptr(unsafe.Pointer(&p[17]))))
		if rc == 0 {
			p[16] = 64
			return
		}
	case 4, 5:
		rc = call(p[0], 0, op+7, load, 0, 0, 0)
		if int64(rc) >= 0 {
			currentLoad[task] = 0
			if op == 4 {
				if rc == 0 {
					p[14] = 10
					return
				}
				p[15] = rc
			}
			return
		}
	default:
		p[14] = 4
		return
	}
	p[14] = runtimeFailure(rc)
}
func threadMutation(p *[32]uint64) {
	op := p[4]
	var rc uint64
	switch op {
	case 2:
		if p[5] != 64 || p[9] == 0 || (p[13]>>32)&^uint64(3) != 0 || p[11] > ^uint64(0)-p[12] {
			p[14] = 1
			return
		}
		rc = call(p[0], 0, 13, uint64(uintptr(unsafe.Pointer(&p[9]))), uint64(uintptr(unsafe.Pointer(&p[17]))), 0, 0)
		if rc == 0 {
			p[16] = 64
			return
		}
	case 3, 4:
		if p[5] != 32 || p[9] == 0 {
			p[14] = 1
			return
		}
		rc = call(p[0], 0, op+11, p[9], 0, 0, 0)
		if rc == 0 {
			return
		}
	case 6:
		if p[5] != 60 || p[10] != 7 || narrow(p, 48) != 96 || p[11] > 0x1000000-96 {
			p[14] = 1
			return
		}
		joinBlock = [6]uint64{scalar(p, 52), p[9], p[7], p[8], p[11], p[1]}
		rc = call(p[0], 0, 32, uint64(uintptr(unsafe.Pointer(&joinBlock))), 48, 0, 0)
		if rc == 0 {
			return
		}
	case 7, 8:
		if p[5] != 32 || p[9] == 0 {
			p[14] = 1
			return
		}
		rc = call(p[0], 0, op+26, p[9], 0, 0, 0)
		if rc == 0 {
			return
		}
	case 9:
		if p[5] != 32 {
			p[14] = 1
			return
		}
		rc = call(p[0], 0, 16, p[9], 0, 0, 0)
		if rc <= 1 {
			p[15] = rc
			return
		}
	default:
		p[14] = 4
		return
	}
	p[14] = runtimeFailure(rc)
}
