// Package guest commits and replays a single full-data JBD2 transaction
// on the supported ext4 disk profile. See Entry for the ownership contract.
package guest

import (
	"glenda/services/storage/storage/profile"
	"unsafe"
)

const (
	block       = 4096
	blocks      = 65536
	volumeBytes = block * blocks

	logBlocks = 4096

	super         = 1024
	recoverFlag   = 4
	magic         = 0xc03b3998
	descriptor    = 1
	commit        = 2
	escape        = 1
	sameUUID      = 2
	lastTag       = 8
	perDescriptor = 508
	maxDirty      = 4085
	highWater     = 2500

	ioError     = ^uint64(4)
	fault       = ^uint64(13)
	invalid     = ^uint64(21)
	tooBig      = ^uint64(26)
	unsupported = ^uint64(94)
	corrupt     = ^uint64(116)
)

type geometry struct {
	blocks, table, journal uint64
}

type volume struct {
	mapping
	deferFlush, deferCommit, deferHomes bool
	count                               *uint64
	base, marks                         unsafe.Pointer
	gate, blocks, journal, js, table    uint64
}

func address(v uint64) unsafe.Pointer       { return *(*unsafe.Pointer)(unsafe.Pointer(&v)) }
func (d volume) byteAt(pos uint64) byte     { return *(*byte)(d.ptr(pos)) }
func (d volume) put(pos uint64, v byte)     { *(*byte)(d.ptr(pos)) = v }
func (d volume) le(pos uint64) uint32       { return *(*uint32)(d.ptr(pos)) }
func (d volume) putLE(pos uint64, v uint32) { *(*uint32)(d.ptr(pos)) = v }
func (d volume) be(pos uint64) uint32 {
	return uint32(d.byteAt(pos))<<24 | uint32(d.byteAt(pos+1))<<16 | uint32(d.byteAt(pos+2))<<8 | uint32(d.byteAt(pos+3))
}
func (d volume) putBE(pos uint64, v uint32) {
	d.put(pos, byte(v>>24))
	d.put(pos+1, byte(v>>16))
	d.put(pos+2, byte(v>>8))
	d.put(pos+3, byte(v))
}

// Callers bound whole blocks within the pinned volume. Copies always
// cross between disjoint home and journal ranges.
func (d volume) blockAt(pos uint64) []byte {
	return unsafe.Slice((*byte)(d.ptr(pos)), block)
}
func (d volume) copyBlock(dst, src uint64) {
	copy(d.blockAt(dst), d.blockAt(src))
}
func (d volume) zeroBlock(pos uint64) {
	clear(d.blockAt(pos))
}

func (d volume) dirty(n uint64) bool {
	return *(*byte)(unsafe.Add(d.marks, n>>3))&(1<<(n&7)) != 0
}

// The first aligned word has already been checked. Group consecutive
// empty words without reading beyond the end of the bitmap loan.
func (d volume) emptySpan(n uint64) uint64 {
	if n+512 <= d.blocks {
		w := (*[8]uint64)(unsafe.Add(d.marks, n/8))
		if w[1]|w[2]|w[3]|w[4]|w[5]|w[6]|w[7] == 0 {
			return 512
		}
	}
	return 64
}

// Skip empty words for sparse changes. The public bitmap ABI also
// permits byte alignment, so never require an unaligned word load.
func (d volume) nextDirty(n uint64) uint64 {
	for n < d.blocks {
		if n&63 == 0 && uintptr(d.marks)&7 == 0 && *(*uint64)(unsafe.Add(d.marks, n/8)) == 0 {
			n += d.emptySpan(n)
		} else if n&7 == 0 && *(*byte)(unsafe.Add(d.marks, n/8)) == 0 {
			n += 8
		} else if d.dirty(n) {
			break
		} else {
			n++
		}
	}
	return n
}

func (d volume) clearMarks() {
	if d.count != nil {
		*d.count = 0
	}
	// The bitmap loan only guarantees byte alignment.
	clear(unsafe.Slice((*byte)(d.marks), d.blocks/8))
}

// A failed transfer leaves persistence uncertain. A new op 1 after a full
// disk reload is the only way to admit more transactions.
var frozen bool

// A single resident volume has exactly one exclusive storage grant. No
// Go stack or pointer into its caller survives a detached durability wait.
var suspended cursor
var receipt uint64

const (
	barrierMode = 0x31464c47
	journalMode = 0x32464c47
	resumeMode  = 0x33464c47
	commitMode  = 0x34464c47
	homeMode    = 0x35464c47
	stale       = ^uint64(115)
)

// The exclusive mount has checkpointed every home block and retired its
// journal, but the disk still advertises a live mount. The in-memory view
// remains clean for the ext4 service. Never carry this state across reloads.
var pendingClean bool

// Entry handles service 5 on a serialized, exclusive volume.
// arg borrows a pinned 4096-byte page for a single call. [0] is the gate,
// [20] a disjoint one-bit-per-block dirty bitmap, [26] the volume VA, [27] its size.
// The optional aligned counter [31] is paired with this bitmap. It counts
// marked home blocks excluding block zero and is private to ext4/storage.
// The service never borrows the user loan. Standard calls return 0 or -errno.
// For the private mounted async mode a positive result identifies an
// outstanding FLUSH. Resume only after joining that exact receipt.
//
//  1. Recover after loading the entire disk, before ext4 mount. No outstanding
//     writes are allowed. Dirty marks are cleared only after success.
//  2. Checkpoint all dirty blocks, clear the recovery bit on disk and flush.
//  3. Invoke before each mutation. Checkpoint at 2500 dirty blocks, leaving
//     room for one 4 MiB write plus metadata within the 4085-block limit.
//  4. Synchronous checkpoint while mounted. The same data, metadata and
//     journal sequence are durable. Defer only the clean unmount marker.
//
// The caller must stop using the window after a persistence error and reload
// from disk before recovery. Never retry an interrupted syscall automatically.
// Driver 6 methods 4 and 5 read/write matching volume and disk byte ranges,
// method 6 flushes all prior writes. Successful transfers must be complete.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*[512]uint64)(address(arg))
	if p[0] == 0 || p[20] == 0 || p[20] > ^uint64(0)-p[27]/(8*block) || p[26] == 0 || p[26]&3 != 0 || p[26] > ^uint64(0)-p[27] {
		return fault
	}
	if p[31]&7 != 0 {
		return fault
	}
	d := volume{deferFlush: p[4] == barrierMode, count: (*uint64)(address(p[31])), base: address(p[26]), marks: address(p[20]), gate: p[0]}
	if p[4] == resumeMode {
		if op != 4 || p[5] == 0 || p[7] > 3 {
			return invalid
		}
		d.deferFlush = p[7] != 0
		d.deferCommit = p[7] == 2
		d.deferHomes = p[7] == 3
		return dispatchReceipt(op, d, p[27], p[5], p[6])
	}
	return dispatch(op, d, p[27])
}

func dispatch(op uint64, d volume, length uint64) uint64 {
	return dispatchReceipt(op, d, length, 0, 0)
}

func dispatchReceipt(op uint64, d volume, length, id, status uint64) uint64 {
	if !ext4profile.Grant(length, d.paged()) {
		return fault
	}
	d.blocks = length / block
	blocked, pending := d.flags()
	if id != 0 {
		if d.paged() || id != receipt || !*blocked || op != 4 || suspended.blocks != d.blocks {
			return stale
		}
		c := suspended
		if d.deferHomes && (c.phase != writeHomes || c.needFlush || !d.deferFlush) {
			return stale
		}
		if d.deferCommit && (!c.singlePage() || c.needFlush || !d.deferFlush) {
			return stale
		}
		receipt = 0
		suspended = cursor{}
		if status != 0 {
			if int64(status) > 0 {
				return ioError
			}
			return status
		}
		d.table, d.journal = c.table, c.journal
		d.js = d.journal * block
		if r := d.run(&c); r != 0 {
			return r
		}
		d.clearMarks()
		*pending = true
		*blocked = false
		return 0
	}
	if !d.paged() && receipt != 0 {
		return ioError
	}
	// Until validate succeeds these are candidates used only for
	// integer comparisons. The inode never supplies a transfer address.
	d.table = ext4profile.Meta(0, uint64(d.le(super+204)>>16)) + 4
	d.journal = uint64(d.le(super + 288))
	d.js = d.journal * block
	layout := geometry{d.blocks, d.table, d.journal}
	bound := d.binding()
	if op == 1 {
		*blocked = true
		if r := d.validate(); r != 0 {
			return r
		}
		if r := d.replay(); r != 0 {
			return r
		}
		if bound != nil {
			*bound = layout
		}
		d.clearMarks()
		*pending = false
		*blocked = false
		return 0
	}
	if op != 2 && op != 3 && op != 4 {
		return invalid
	}
	if *blocked {
		return ioError
	}
	if bound != nil && (bound.blocks != d.blocks || bound.table != d.table || bound.journal != d.journal) {
		*blocked = true
		return corrupt
	}
	// Admission is constant time on the serialized ext4 fast path.
	// Recount the bitmap independently before every durable publication.
	if op == 3 && d.count != nil && *d.count < highWater-1 {
		return 0
	}
	count := uint64(1)
	for j := uint64(0); j < d.blocks; {
		var mask uint64
		if uintptr(d.marks)&7 == 0 {
			mask = *(*uint64)(unsafe.Add(d.marks, j/8))
			if mask == 0 {
				j += d.emptySpan(j)
				continue
			}
		} else {
			for i := uint64(0); i < 8; i++ {
				mask |= uint64(*(*byte)(unsafe.Add(d.marks, j/8+i))) << (8 * i)
			}
		}
		if j == 0 {
			mask &^= 1
		}
		if j+64 > d.journal && j < d.journal+logBlocks {
			for i := uint64(0); i < 64; i++ {
				if j+i >= d.journal && j+i < d.journal+logBlocks && mask&(1<<i) != 0 {
					return corrupt
				}
			}
		}
		for mask != 0 {
			mask &= mask - 1
			count++
		}
		j += 64
	}
	if d.count != nil && *d.count != count-1 {
		return corrupt
	}
	if op == 3 && count < highWater {
		return 0
	}
	if count > maxDirty {
		return tooBig
	}
	if r := d.validate(); r != 0 {
		return r
	}
	// A clean unmount requires the last reference to every unlinked
	// inode to have been released by ext4.
	if op == 2 && d.le(super+232) != 0 {
		return corrupt
	}
	if d.be(d.js+28) != 0 || d.le(super+96)&recoverFlag != 0 {
		return corrupt
	}
	// A clean mounted flush borrows no data and makes no changes to
	// journal state. A positive reply is a private pending receipt,
	// never success. The host joins it before any subsequent mutation.
	if op == 4 && d.deferFlush && !d.paged() && count == 1 && !d.dirty(0) {
		r := call(d.gate, 6, 6, 0, 0, barrierMode, 0)
		if int64(r) < 0 {
			*blocked = true
		}
		return r
	}
	*blocked = true
	if count == 1 && !d.dirty(0) {
		if op == 2 && *pending {
			// No new writes since the last mounted checkpoint. Its clean
			// superblock is still in the resident window.
			if r := d.persist(0, block); r != 0 {
				return r
			}
			*pending = false
		} else if r := d.flush(); r != 0 {
			return r
		}
	} else {
		if r := d.sync(count, op == 4); r != 0 {
			return r
		}
		*pending = op == 4
	}
	d.clearMarks()
	*blocked = false
	return 0
}

func (d volume) transfer(op, pos, n uint64) uint64 {
	for n != 0 {
		amount := n
		if amount > 4<<20 {
			amount = 4 << 20
		}
		r := d.io(op, pos, amount)
		if int64(r) < 0 {
			return r
		}
		if r != 0 && r != amount {
			return ioError
		}
		pos += amount
		n -= amount
	}
	return 0
}
func (d volume) flush() uint64 {
	r := d.io(6, 0, 0)
	if int64(r) > 0 {
		return ioError
	}
	return r
}
func (d volume) persist(pos, n uint64) uint64 {
	if r := d.transfer(5, pos, n); r != 0 {
		return r
	}
	return d.flush()
}
