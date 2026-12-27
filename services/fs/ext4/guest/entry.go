package guest

import (
	"glenda/services/storage/storage/profile"
	"unsafe"
)

const (
	noEntry     = ^uint64(1)
	ioError     = ^uint64(4)
	fault       = ^uint64(13)
	notDir      = ^uint64(19)
	isDir       = ^uint64(20)
	invalid     = ^uint64(21)
	tooSmall    = ^uint64(33)
	unsupported = ^uint64(94)
	dirty       = ^uint64(116)
	regular     = 0x8000
	socketNode  = 0xc000
	fifoNode    = 0x1000
	directory   = 0x4000
	symlink     = 0xa000
	block       = 4096
	blocks      = 65536
	maxInodes   = 64 * 8192
)

// The loader supplies aligned, stable little-endian mappings. Only the loader
// may supply addresses. The disk, page and buffer grants must be disjoint.
type region struct {
	mapping
	base, marks unsafe.Pointer
	count       *uint64
	units       uint64
}

// units is set only after checking the grant. Native block-level tests
// and the original two-group volume both use the small geometry.
func (d region) limit() uint64 {
	if d.units != 0 {
		return d.units
	}
	return blocks
}
func (d region) ipg() uint64        { return ext4profile.IPG(d.limit()) }
func (d region) groups() uint64     { return (d.limit() + 32767) / 32768 }
func (d region) inodeCount() uint64 { return d.groups() * d.ipg() }
func address(a uint64) region       { return region{base: *(*unsafe.Pointer)(unsafe.Pointer(&a))} }

func (r region) byteAt(i uint64) byte  { return *(*byte)(r.ptr(i)) }
func (r region) put(i uint64, b byte)  { *(*byte)(r.ptr(i)) = b }
func (r region) short(i uint64) uint64 { return uint64(*(*uint16)(r.ptr(i))) }
func (r region) word(i uint64) uint64  { return uint64(*(*uint32)(r.ptr(i))) }

// Entry borrows a 4096-byte call page at arg for one synchronous operation.
// Little-endian words [0..6] are disk address, disk bytes, buffer address,
// buffer bytes, inode, offset, count. No references survive the call.
// 1 validates the mount and returns root inode 2. 2 looks up one count-byte
// name without a terminator and returns its inode. 3 reads up to count bytes
// into the buffer and returns bytes copied. 4 stats an inode and returns 0.
// 5 enumerates one entry starting at offset (initially zero), returning name
// bytes copied without a terminator or zero at EOF. Word 7 is the next offset.
// Successful 1, 2, 4 and nonempty 5 set words [8..18] to inode, mode, size,
// uid, gid, links, sectors, atime, mtime, ctime (seconds) and device number.
// 18 returns zero and sets words [8..15] to magic, block size, usable blocks,
// free blocks, available blocks, inodes, free inodes, and folded UUID.
// Negative errno results invalidate outputs, including partial buffer writes.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*[512]uint64)(address(arg).base)
	if p[0] == 0 || p[0]&3 != 0 || p[0] > ^uint64(0)-p[1] || (p[3] != 0 && (p[2] == 0 || p[2] > ^uint64(0)-p[3])) {
		return fault
	}
	d := address(p[0])
	if op >= 6 && op <= 17 && op != 15 && op != 16 || op == 20 || op == 1 && p[20] != 0 {
		if p[20] == 0 || p[20] > ^uint64(0)-p[1]/(8*block) {
			return fault
		}
		d.marks = address(p[20]).base
		if p[31] != 0 {
			if p[31]&7 != 0 {
				return fault
			}
			d.count = (*uint64)(address(p[31]).base)
		}
	}
	return dispatch(op, p, d, p[1], address(p[2]), p[3])
}

// Call uses slice bounds in place of raw grants for native verification.
// The page, disk and buffer must not overlap.
func Call(op uint64, p *[512]uint64, disk, buf []byte) uint64 {
	return dispatch(op, p, region{base: unsafe.Pointer(unsafe.SliceData(disk))}, uint64(len(disk)), region{base: unsafe.Pointer(unsafe.SliceData(buf))}, uint64(len(buf)))
}

// CallWritable is Call with an additional exclusive, disjoint dirty bitmap.
// The caller serializes mutations and commits all marked blocks together.
func CallWritable(op uint64, p *[512]uint64, disk, buf []byte, marks *[8192]byte) uint64 {
	if marks == nil {
		return fault
	}
	return CallVolume(op, p, disk, buf, marks[:])
}

// CallVolume requires exactly one dirty bit per block, including padding.
func CallVolume(op uint64, p *[512]uint64, disk, buf, marks []byte) uint64 {
	if len(marks) != len(disk)/(block*8) {
		return fault
	}
	return dispatch(op, p, region{base: unsafe.Pointer(unsafe.SliceData(disk)), marks: unsafe.Pointer(unsafe.SliceData(marks))}, uint64(len(disk)), region{base: unsafe.Pointer(unsafe.SliceData(buf))}, uint64(len(buf)))
}

func dispatch(op uint64, p *[512]uint64, d region, length uint64, b region, capacity uint64) uint64 {
	if op == 1 && !d.paged() {
		clear(leaves[:])
		checkedMount = 0
		nextLeaf = 0
	}
	if !ext4profile.Grant(length, d.paged()) {
		return invalid
	}
	d.units = length / block
	if uintptr(d.base)&3 != 0 || d.short(1024+56) != 0xef53 {
		return invalid
	}
	if d.short(1024+58) != 1 || d.word(1024+96)&4 != 0 {
		return dirty
	}
	if d.word(1024) != d.inodeCount() || d.word(1028) != d.limit() || d.word(1024+336) != 0 ||
		d.word(1024+20) != 0 || d.word(1024+24) != 2 || d.word(1024+32) != 32768 || d.word(1024+40) != d.ipg() ||
		d.short(1024+88) != 256 || d.word(1024+92) != 0x3c || d.word(1024+96) != 0x2c2 ||
		d.word(1024+100) != 0x46b || d.word(1024+224) != 8 || d.short(1024+254) != 64 {
		return unsupported
	}
	head := d.word(orphanHead)
	if op != 1 && head != 0 && (head > d.inodeCount() || d.refs()[head] == 0) {
		return dirty
	}
	num := p[4]
	if op == 1 {
		if uint64(d.crc(^uint32(0), 1024, 1020)) != d.word(2044) {
			return ioError
		}
		// A writable mount must exclude exactly the journal that storage
		// recovered. Check the superblock backup against the sealed inode.
		log := d.word(1024 + 288)
		i := d.inodeRecord(8, false)
		if i == 0 || d.byteAt(1024+253) != 1 || d.word(i+60) != log || d.word(i+56) != ext4profile.JournalBlocks ||
			!ext4profile.Data(d.limit(), d.short(1024+206), log, ext4profile.JournalBlocks) {
			return ioError
		}
		num = 2
	}
	i := d.inode(num)
	if i == 0 {
		return ioError
	}
	switch op {
	case 1:
		if d.short(i)&0xf000 != directory {
			return ioError
		}
		if d.limit() != blocks && !d.checkGroups() {
			return ioError
		}
		if d.paged() {
			// MountPaged validates all retained references before publication.
			d.stat(p, num, i)
			return num
		}
		if d.count != nil {
			checkedMount = uintptr(d.base)
		}
		if head != 0 {
			if rc := d.recoverOrphans(p[19]); rc != 0 {
				return rc
			}
		}
		for j := 0; j < len(holds); j++ {
			holds[j] = 0
		}
		d.stat(p, num, i)
		return num
	case 19:
		if d.refs()[num] == 65535 {
			return tooManyLinks
		}
		d.refs()[num]++
		return 0
	case 20:
		return d.putInode(num, i, p[19])
	case 2, 5:
		if d.short(i+26) == 0 && d.short(i)&0xf000 == directory {
			if op == 5 {
				return 0
			}
			return noEntry
		}
		return d.scan(op, p, i, b, capacity)
	case 3:
		n := p[6]
		if n > capacity {
			n = capacity
		}
		rc := d.read(num, i, p[5], b, n)
		// A mapping read can request a weak identity hint. The marker
		// cannot collide with the 32-bit timestamp returned by stat.
		if p[16] == ^uint64(0x474d4150) && p[17] == 0 && p[18] == 0 && rc >= 4096 && rc <= n && num < 1<<24 && d.short(i)&0xf000 == regular {
			p[16] = num
			p[17] = d.word(i+100)<<32 | d.short(i+124) | d.short(i+130)<<16
			p[18] = ^uint64(0x46504147)
		}
		return rc
	case 18:
		if d.word(1024+584) > d.limit() {
			return ioError
		}
		p[8] = 0xef53
		p[9] = block
		p[10] = d.limit() - d.word(1024+584)
		p[11] = d.word(1024 + 12)
		p[12] = 0
		if p[11] > d.word(1024+8) {
			p[12] = p[11] - d.word(1024+8)
		}
		p[13] = d.word(1024)
		p[14] = d.word(1024 + 16)
		p[15] = d.word(1128) ^ d.word(1136) | (d.word(1132)^d.word(1140))<<32
		return 0
	case 15, 16:
		return d.xattr(op, p, i, b, capacity)
	case 4:
		d.stat(p, num, i)
		return 0
	}
	if d.marks == nil {
		return fault
	}
	if d.short(i+26) == 0 && d.short(i)&0xf000 == directory {
		return noEntry
	}
	return d.mutate(op, p, i, b, capacity)
}
