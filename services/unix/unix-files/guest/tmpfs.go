package guest

import "unsafe"

// All tmpfs mounts share a bounded 16 MiB volatile grant. Each file owns
// a chain of zero-initialized pages. A directory entry can be a second name
// for a node. Objects survive unlink while a descriptor or cwd holds them.
const (
	noSpace     = ^uint64(27)
	crossDevice = ^uint64(17)
)

type ramNode struct {
	parent, target, mode, uid, gid, size, refs, links, atime, mtime, ctime, first, length, volumeID uint64
	name                                                                                            [255]byte
}
type ramFS struct {
	ready       bool
	nativeReady bool
	quota       [4]uint64
	mountMode   [4]uint16 // initial permissions, independent of subsequent chmod
	coveredLock uint64
	nodes       [2048]ramNode
	next        [3801]uint16
	data        [3800][4096]byte
	// Only named entries are indexed. A chain holds entry slots, never
	// hard-link targets. Slot zero terminates each chain.
	heads    [2048]uint16
	chain    [2048]uint16
	previous [2048]uint16
}

func (p *page) ram() *ramFS {
	if p[32] == 0 || p[32]&7 != 0 || p[33] < uint64(unsafe.Sizeof(ramFS{})) || p[32] > ^uint64(0)-p[33] {
		return nil
	}
	r := (*ramFS)(address(p[32]))
	if !r.ready {
		for j := 1; j <= 3; j++ {
			n := &r.nodes[j]
			n.volumeID = ramBase + uint64(j)
			n.parent = 2
			if j == 2 {
				n.parent = devRoot
			}
			n.mode = 0041777
			if j == 1 {
				n.mode = 0040755
			}
			r.mountMode[j] = uint16(n.mode & 07777)
			n.links = 2
			n.ctime, n.mtime, n.atime = p[19], p[19], p[19]
		}
		r.ready = true
	}
	return r
}
func (r *ramFS) node(id uint64) *ramNode {
	if r == nil || id < ramBase || id >= ramBase+uint64(len(r.nodes)) {
		return nil
	}
	n := &r.nodes[id-ramBase]
	if n.mode == 0 {
		return nil
	}
	return n
}
func (r *ramFS) volume(id uint64) uint64 {
	if r.node(id) == nil {
		return 0
	}
	return r.node(id).volumeID
}

// Keep the covered directory and its subtree in /run. Only lookups and
// enumeration of that single name cross the temporary mount.
func (r *ramFS) mountLock(b *buffer, now uint64) uint64 {
	id := r.find(runRoot, b, uint64(len("/run/")), uint64(len("lock")))
	if id == 0 {
		return noEntry
	}
	dir := r.node(r.target(id))
	if dir == nil || dir.mode&0170000 != 0040000 {
		return notDir
	}
	r.coveredLock = id
	r.nodes[0] = ramNode{parent: runRoot, volumeID: lockRoot, mode: 0041777, links: 2, ctime: now, mtime: now, atime: now}
	return 0
}

// An unmounted temporary filesystem is discarded only after every open
// description and cwd has left it. Other volumes share the allocator.
func (r *ramFS) discard(root uint64) {
	for j := 4; j < len(r.nodes); j++ {
		n := &r.nodes[j]
		if n.volumeID != root {
			continue
		}
		r.detach(uint16(j))
		r.resize(n, 0)
		*n = ramNode{}
	}
	if root == lockRoot {
		r.nodes[0] = ramNode{}
		r.coveredLock = 0
		return
	}
	n := r.node(root)
	n.links, n.uid, n.gid = 2, 0, 0
	n.mode = 0041777
	if root == runRoot {
		n.mode = 0040755
	}
}

func (n *ramNode) stat(p *page, id uint64) {
	p[8], p[9], p[10], p[11], p[12], p[13] = id, n.mode, n.size, n.uid, n.gid, n.links
	p[14], p[15], p[16], p[17], p[18] = (n.size+4095)/4096*8, n.atime, n.mtime, n.ctime, 0
}

// Name bytes and the parent are still checked on every match, including
// when all 2044 entries collide. The serialized dispatcher owns updates.
func nameHash(h uint32, c byte) uint32 {
	return (h ^ uint32(c)) * 16777619
}

func (n *ramNode) bucket() uint32 {
	h := uint32(n.parent)
	for i := uint64(0); i < n.length; i++ {
		h = nameHash(h, n.name[i])
	}
	return h & 2047
}

func (r *ramFS) detach(slot uint16) {
	n := &r.nodes[slot]
	if n.length == 0 {
		return
	}
	prev, next := r.previous[slot], r.chain[slot]
	if prev == 0 {
		r.heads[n.bucket()] = next
	} else {
		r.chain[prev] = next
	}
	if next != 0 {
		r.previous[next] = prev
	}
	r.previous[slot], r.chain[slot], n.length = 0, 0, 0
}

func (r *ramFS) setName(slot uint16, parent uint64, b *buffer, start, size uint64) {
	r.detach(slot)
	n := &r.nodes[slot]
	n.parent, n.length = parent, size
	for i := uint64(0); i < size; i++ {
		n.name[i] = b[start+i]
	}
	index := n.bucket()
	if head := r.heads[index]; head != 0 {
		r.previous[head] = slot
		r.chain[slot] = head
	}
	r.heads[index] = slot
}
func (r *ramFS) find(parent uint64, b *buffer, start, size uint64) uint64 {
	h := uint32(parent)
	for i := uint64(0); i < size; i++ {
		h = nameHash(h, b[start+i])
	}
	index := h & 2047
	for j := r.heads[index]; j != 0; j = r.chain[j] {
		n := &r.nodes[j]
		if n.parent != parent || n.length != size {
			continue
		}
		i := uint64(0)
		for i < size && n.name[i] == b[start+i] {
			i++
		}
		if i == size {
			return uint64(j) + ramBase
		}
	}
	return 0
}
func (r *ramFS) target(id uint64) uint64 {
	if id != 0 && id == r.coveredLock {
		return lockRoot
	}
	if id != 0 && r.nodes[id-ramBase].target != 0 {
		return r.nodes[id-ramBase].target
	}
	return id
}

func (r *ramFS) resize(n *ramNode, size uint64) uint64 {
	if size > uint64(len(r.data))*4096 {
		return noSpace
	}
	old, need := (n.size+4095)/4096, (size+4095)/4096
	if need > old {
		if r.exceeds(n.volumeID, need-old) {
			return noSpace
		}
		free := uint64(0)
		for i := 1; i < len(r.next); i++ {
			if r.next[i] == 0 {
				free++
			}
		}
		if free < need-old {
			return noSpace
		}
	}
	prev, cur := uint64(0), n.first
	for k := uint64(0); k < old && k < need; k++ {
		prev, cur = cur, uint64(r.next[cur])
	}
	if need < old {
		if prev == 0 {
			n.first = 0
		} else {
			r.next[prev] = 0xffff
		}
		for cur != 0 && cur != 0xffff {
			next := r.next[cur]
			r.next[cur] = 0
			cur = uint64(next)
		}
	}
	if size < n.size && size%4096 != 0 {
		for j := size % 4096; j < 4096; j++ {
			r.data[prev-1][j] = 0
		}
	}
	for i := 1; old < need && i < len(r.next); i++ {
		if r.next[i] != 0 {
			continue
		}
		if prev == 0 {
			n.first = uint64(i)
		} else {
			r.next[prev] = uint16(i)
		}
		prev = uint64(i)
		r.next[i] = 0xffff
		for j := 0; j < 4096; j++ {
			r.data[i-1][j] = 0
		}
		old++
	}
	n.size = size
	return 0
}
func (r *ramFS) transfer(n *ramNode, p *page, write bool, off, start, count uint64) uint64 {
	if count > p[3] || start > p[3]-count {
		return fault
	}
	if count == 0 {
		return 0
	}
	if write {
		if off > ^uint64(0)-count {
			return noSpace
		}
		if off+count > n.size {
			if rc := r.resize(n, off+count); rc != 0 {
				return rc
			}
		}
		n.mtime, n.ctime = p[19], p[19]
	} else {
		if off >= n.size {
			return 0
		}
		if count > n.size-off {
			count = n.size - off
		}
	}
	b := p.data()
	cur := n.first
	for j := off / 4096; j > 0; j-- {
		cur = uint64(r.next[cur])
	}
	for i := uint64(0); i < count; i++ {
		pos := (off + i) % 4096
		if i != 0 && pos == 0 {
			cur = uint64(r.next[cur])
		}
		if write {
			r.data[cur-1][pos] = b[start+i]
		} else {
			b[start+i] = r.data[cur-1][pos]
		}
	}
	return count
}
func (r *ramFS) free(n *ramNode) {
	if n.refs == 0 && n.links == 0 {
		r.resize(n, 0)
		*n = ramNode{}
	}
}
func (r *ramFS) removable(id uint64, dir bool) uint64 {
	if id != 0 && id == r.coveredLock {
		return busy
	}
	if id == 0 {
		return noEntry
	}
	n := r.node(r.target(id))
	if n.mode&0170000 == 0040000 {
		if !dir {
			return isDir
		}
		for j := 4; j < len(r.nodes); j++ {
			if r.nodes[j].parent == id && r.nodes[j].length != 0 {
				return ^uint64(38)
			}
		}
	} else if dir {
		return notDir
	}
	return 0
}
func (r *ramFS) remove(id, time uint64) {
	entry := &r.nodes[id-ramBase]
	n := r.node(r.target(id))
	parent := r.node(entry.parent)
	parent.mtime, parent.ctime = time, time
	n.ctime = time
	if n.mode&0170000 == 0040000 {
		n.links = 0
		parent.links--
	} else {
		n.links--
	}
	r.detach(uint16(id - ramBase))
	if entry != n {
		*entry = ramNode{}
	}
	r.free(n)
}
func (r *ramFS) enumerate(p *page, id, cookie uint64) uint64 {
	if cookie > uint64(len(r.nodes)) {
		return 0
	}
	b := p.data()
	if cookie < 2 {
		p[8], p[9], p[7] = id, 0040755, cookie+1
		if cookie == 1 {
			p[8] = r.node(id).parent
			return b.text(0, "..")
		}
		return b.text(0, ".")
	}
	for j := cookie; j < uint64(len(r.nodes)); j++ {
		n := &r.nodes[j]
		if n.parent != id || n.length == 0 {
			continue
		}
		for k := uint64(0); k < n.length; k++ {
			b[k] = n.name[k]
		}
		num := r.target(ramBase + j)
		r.node(num).stat(p, num)
		p[7] = j + 1
		return n.length
	}
	return 0
}

func (r *ramFS) operate(p *page, op, id, arg, count, extra uint64) uint64 {
	n := r.node(id)
	if n == nil {
		return noEntry
	}
	kind := n.mode & 0170000
	b := p.data()
	switch op {
	case 21:
		n.refs++
		return 0
	case 22:
		if n.refs == 0 {
			return invalid
		}
		n.refs--
		r.free(n)
		return 0
	case 20:
		for j := 8; j <= 15; j++ {
			p[j] = 0
		}
		p[8], p[9], p[10], p[13] = 0x1021994, 4096, uint64(len(r.data)), uint64(len(r.nodes))-1
		for j := 1; j < len(r.next); j++ {
			if r.next[j] == 0 {
				p[11]++
			}
		}
		r.limitStat(p, n.volumeID)
		p[12] = p[11]
		for j := 1; j < len(r.nodes); j++ {
			if r.nodes[j].mode == 0 && r.nodes[j].target == 0 {
				p[14]++
			}
		}
		return 0
	case 3, 6:
		if kind == 0140000 {
			return invalid
		}
		if kind == 0040000 {
			return isDir
		}
		return r.transfer(n, p, op == 6, arg, 0, count)
	case 4:
		n.stat(p, id)
		return 0
	case 5:
		if kind != 0040000 {
			return notDir
		}
		return r.enumerate(p, id, arg)
	case 8:
		if kind != 0100000 {
			return invalid
		}
		rc := r.resize(n, arg)
		if rc == 0 {
			n.ctime, n.mtime = p[19], p[19]
		}
		return rc
	case 13:
		if arg&1 != 0 {
			n.mode = kind | p[9]&07777
		}
		if arg&2 != 0 {
			n.uid = p[11]
		}
		if arg&4 != 0 {
			n.gid = p[12]
		}
		if arg&8 != 0 {
			n.atime = p[15]
		}
		if arg&16 != 0 {
			n.mtime = p[16]
		}
		n.ctime = p[19]
		return 0
	case 14, 15, 16, 17:
		return ^uint64(94)
	}
	if kind != 0040000 {
		return notDir
	}
	if n.links == 0 {
		return noEntry
	}
	if count == 0 || count > 255 || extra > 4095 {
		return invalid
	}
	entry := r.find(id, b, 0, count)
	switch op {
	case 23:
		if count == 1 && b[0] == '.' {
			entry = id
		}
		if count == 2 && b[0] == '.' && b[1] == '.' {
			return n.parent
		}
		if entry == 0 {
			return noEntry
		}
		target := r.target(entry)
		r.node(target).stat(p, target)
		return target
	case 9:
		if rc := r.removable(entry, arg == 1); rc != 0 {
			return rc
		}
		r.remove(entry, p[19])
		return 0
	case 11:
		if entry == 0 {
			return noEntry
		}
		if entry == r.coveredLock {
			return busy
		}
		if extra == 0 || extra > 255 {
			return invalid
		}
		if r.volume(id) != r.volume(arg) {
			return crossDevice
		}
		dst := r.node(arg)
		if dst == nil || dst.mode&0170000 != 0040000 {
			return notDir
		}
		if dst.links == 0 {
			return noEntry
		}
		dir := r.node(r.target(entry)).mode&0170000 == 0040000
		if dir {
			for j := arg; j >= ramBase; j = r.node(j).parent {
				if j == entry {
					return invalid
				}
			}
		}
		old := r.find(arg, b, count, extra)
		if old != 0 {
			if r.target(old) == r.target(entry) {
				return 0
			}
			if rc := r.removable(old, dir); rc != 0 {
				return rc
			}
			r.remove(old, p[19])
		}
		if dir {
			n.links--
			dst.links++
		}
		r.setName(uint16(entry-ramBase), arg, b, count, extra)
		n.mtime, n.ctime, dst.mtime, dst.ctime = p[19], p[19], p[19], p[19]
		return 0
	case 7, 10, 12:
		if entry != 0 {
			return exists
		}
	default:
		return invalid
	}
	for j := 4; j < len(r.nodes); j++ {
		node := &r.nodes[j]
		if node.mode != 0 || node.target != 0 {
			continue
		}
		num := ramBase + uint64(j)
		if op == 10 {
			src := r.node(arg)
			if src == nil || r.volume(arg) != r.volume(id) {
				return crossDevice
			}
			if src.mode&0170000 == 0040000 || src.links == 0 {
				return invalid
			}
			node.target = arg
			src.links++
			src.ctime = p[19]
			num = arg
		} else {
			if op == 12 {
				arg = 0120777
				if extra == 0 {
					return invalid
				}
				if rc := r.transfer(node, p, true, 0, count, extra); int64(rc) < 0 {
					return rc
				}
			}
			node.mode, node.uid, node.gid, node.links = arg, p[11], p[12], 1
			if arg&0170000 == 0040000 {
				node.links++
				n.links++
			}
			node.atime, node.mtime, node.ctime = p[19], p[19], p[19]
		}
		node.volumeID = n.volumeID
		r.setName(uint16(j), id, b, 0, count)
		n.mtime, n.ctime = p[19], p[19]
		return num
	}
	return noSpace
}
