// Package guest implements synchronous path traversal over filesystem grants.
package guest

import "unsafe"

const (
	ext4      = 3
	root      = 2
	pathMax   = 4096
	directory = 0x4000
	regular   = 0x8000
	symlink   = 0xa000

	noEntry     = ^uint64(1)
	ioError     = ^uint64(4)
	fault       = ^uint64(13)
	notDir      = ^uint64(19)
	isDir       = ^uint64(20)
	invalid     = ^uint64(21)
	tooBig      = ^uint64(26)
	tooLong     = ^uint64(35)
	loop        = ^uint64(39)
	unsupported = ^uint64(94)
)

type page [512]uint64

func address(a uint64) unsafe.Pointer { return *(*unsafe.Pointer)(unsafe.Pointer(&a)) }

func (p *page) request(op, inode, offset, size, extra uint64) uint64 {
	return call(p[0], ext4, op, inode, offset, size, extra)
}

// Entry takes a loader-owned control page and a disjoint data loan. Operations
// 1 and 3..17 retain the backend ABI. Operations 2, 18 and 19 take a starting
// inode (word 4, zero means root) and an unterminated path (word 6 bytes).
// 2 returns the inode and stat, with bit 0 of word 5 suppressing final link
// traversal. 18 returns the parent and replaces the path with the final name
// (word 18 bytes). 19 replaces the path with the entire file and returns size.
//
//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return fault
	}
	p := (*page)(address(arg))
	if p[0] == 0 || p[2] == 0 || p[2] > ^uint64(0)-p[3] {
		return fault
	}
	switch op {
	case 23: // Single component for namespace walks crossing a volatile mount.
		return p.request(2, p[4], 0, p[6], 0)
	case 20, 21, 22: // statfs, acquire inode, release inode
		return p.request(op-2, p[4], 0, 0, 0)
	case 2, 18, 19:
		inode := p.resolve(op)
		if op != 19 || int64(inode) < 0 {
			return inode
		}
		if p[9]&0xf000 == directory {
			return isDir
		}
		if p[9]&0xf000 != regular {
			return invalid
		}
		size := p[10]
		if size > p[3] {
			return tooBig
		}
		n := p.request(3, inode, 0, size, 0)
		if int64(n) >= 0 && n != size {
			return ioError
		}
		return n
	}
	if op == 0 || op > 17 {
		return unsupported
	}
	return p.request(op, p[4], p[5], p[6], p[7])
}

type loan struct{ base unsafe.Pointer }

func (b loan) at(i uint64) byte     { return *(*byte)(unsafe.Add(b.base, i)) }
func (b loan) put(i uint64, c byte) { *(*byte)(unsafe.Add(b.base, i)) = c }

// Anchor the remaining path at the end of the loan. This leaves the first
// page free for component lookups and link reads. Prepending a link target
// never moves the unconsumed suffix. File reads reclaim the whole loan.
func (p *page) resolve(op uint64) uint64 {
	n, end := p[6], p[3]
	if n == 0 {
		return noEntry
	}
	if n >= pathMax {
		return tooLong
	}
	if end < 2*pathMax {
		return fault
	}
	b := loan{address(p[2])}
	pos := end - n
	for i := uint64(0); i < n; i++ {
		c := b.at(i)
		if c == 0 {
			return invalid
		}
		b.put(pos+i, c)
	}
	dir := p[4]
	if dir == 0 || b.at(pos) == '/' {
		dir = root
	}
	if err := p.request(4, dir, 0, 0, 0); int64(err) < 0 {
		return err
	}
	links := 0
	for {
		if p[9]&0xf000 != directory {
			return notDir
		}
		for pos < end && b.at(pos) == '/' {
			pos++
		}
		if pos == end {
			if op == 18 {
				return invalid
			}
			return dir
		}
		// Search requires execute permission on each directory traversed,
		// including the directory containing a parent-operation leaf.
		if p[28] != 0 {
			mode := p[9]
			if p[28] == p[11] {
				mode >>= 6
			} else if p.inGroup(p[12]) {
				mode >>= 3
			}
			if mode&1 == 0 {
				return ^uint64(12)
			}
		}
		start := pos
		for pos < end && b.at(pos) != '/' {
			if pos-start == 255 {
				return tooLong
			}
			b.put(pos-start, b.at(pos))
			pos++
		}
		length := pos - start
		dot := length == 1 && b.at(0) == '.'
		up := length == 2 && b.at(0) == '.' && b.at(1) == '.'
		if op == 18 {
			next := pos
			for next < end && b.at(next) == '/' {
				next++
			}
			if next == end {
				if dot || up {
					return invalid
				}
				p[18] = length
				return dir
			}
		}
		if dot || (up && dir == root) {
			continue
		}
		child := p.request(2, dir, 0, length, 0)
		if int64(child) < 0 {
			return child
		}
		if p[9]&0xf000 != symlink || (pos == end && op == 2 && p[5]&1 != 0) {
			if pos == end {
				return child
			}
			dir = child
			continue
		}
		if links == 40 {
			return loop
		}
		links++
		size := p[10]
		if size == 0 {
			return noEntry
		}
		if size >= pathMax-(end-pos) {
			return tooLong
		}
		got := p.request(3, child, 0, size, 0)
		if int64(got) < 0 {
			return got
		}
		if got != size {
			return ioError
		}
		pos -= size
		for i := uint64(0); i < size; i++ {
			c := b.at(i)
			if c == 0 {
				return ioError
			}
			b.put(pos+i, c)
		}
		if b.at(pos) == '/' {
			dir = root
		}
		if err := p.request(4, dir, 0, 0, 0); int64(err) < 0 {
			return err
		}
	}
}

// Only the populated prefix belongs to this caller.
func (p *page) inGroup(gid uint64) bool {
	if p[29] == gid {
		return true
	}
	for j := uint64(0); j < p[160] && j < 64; j++ {
		if p[161+j] == gid {
			return true
		}
	}
	return false
}
