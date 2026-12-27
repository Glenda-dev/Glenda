// Package ext4profile defines the geometry common to the allocator and
// journal. All addresses are 4 KiB filesystem blocks relative to the grant.
package ext4profile

const (
	Group         = 32768
	PairBytes     = 2 * Group * 4096
	JournalBlocks = 4096
)

// A raw window spans complete pairs of groups. The one partial final
// group is private to the partition-scoped blockcache device.
func Grant(length uint64, paged bool) bool {
	if paged {
		return length == 224<<20
	}
	return length >= PairBytes && length <= 8<<30 && length%PairBytes == 0
}

func IPG(blocks uint64) uint64 {
	if blocks <= 2*Group {
		return 32768
	}
	return 8192
}

// The supported layout packs two block maps, two inode maps and both
// inode tables into each even group. Only the first flex has a prefix
// containing a superblock, one descriptor block and the resize reserve.
func Meta(group, reserve uint64) uint64 {
	if group < 2 {
		return 2 + reserve
	}
	return (group &^ 1) * Group
}

func Reserved(group, reserve, ipg uint64) uint64 {
	if group&1 == 0 {
		return Meta(group, reserve) - group*Group + 4 + ipg/8
	}
	// sparse_super backup groups up to the maximum of 64 groups.
	switch group {
	case 1, 3, 5, 7, 9, 25, 27, 49:
		return 2 + reserve
	}
	return 0
}

// Exclude all metadata even if a run straddles a group boundary.
func Data(blocks, reserve, start, n uint64) bool {
	if n == 0 || start >= blocks || n > blocks-start {
		return false
	}
	for group := start / Group; group*Group < start+n; group++ {
		if used := Reserved(group, reserve, IPG(blocks)); used != 0 && group*Group+used > start {
			return false
		}
	}
	return true
}
