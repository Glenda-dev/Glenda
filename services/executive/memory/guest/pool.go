// Package guest owns the non-pageable physical page policy for the resident
// user RAM grant. The boot CPU invokes this leaf even while manipulating
// translations. No service gate, heap, ordinary runtime or I/O is reachable.
package guest

import "unsafe"

const (
	batch         = 64
	capacity      = 126 << 8 // 126 MiB in 4 KiB pages
	page          = 4096
	wideBits      = 21
	wideCapacity  = 1 << wideBits
	metadataVA    = 0xffffffe000000000
	metadataBytes = 32 << 20
	invalid       = ^uint64(21)
	busy          = ^uint64(15)
	noMemory      = ^uint64(11)
	stale         = ^uint64(115)
	overflow      = ^uint64(74)
)

// A token contains a nonwrapping per-frame generation and the grant-relative
// index. Odd generations are outstanding. Zero is never a valid token.
type pool struct {
	epoch, base, count, available uint64
	storage                       uint64
	free                          [capacity]uint32
	generation                    [capacity]uint64
}

// The expanded preset has its own pinned RW/NX grant. Do not put
// multi-MiB arrays in the module image or pass them by value.
type metadata struct {
	free       [wideCapacity]uint32
	generation [wideCapacity]uint64
}

type control struct {
	reserved              [4]uint64
	epoch                 uint64
	n                     uint64
	base                  uint64
	size                  uint64
	free                  uint64
	data                  [batch]uint64
	storage, storageBytes uint64 // words 73 and 74
}

func (m *pool) apply(op uint64, p *control) uint64 {
	free, generation := m.free[:], m.generation[:]
	bits := uint64(16)
	if p.storage != 0 {
		if p.storageBytes != metadataBytes || p.storage&7 != 0 || p.storage > ^uint64(0)-metadataBytes {
			return invalid
		}
		if op != 1 && m.storage != p.storage {
			return stale
		}
		// The host zeroed this dedicated grant before admission. Its
		// address and length are fixed across the lifetime of the pool.
		meta := (*metadata)(*(*unsafe.Pointer)(unsafe.Pointer(&p.storage)))
		free, generation = meta.free[:], meta.generation[:]
		bits = wideBits
	} else if p.storageBytes != 0 || m.storage != 0 {
		return invalid
	}
	if op == 1 {
		if m.count != 0 {
			return busy
		}
		if p.epoch == 0 || p.base == 0 || p.base&(page-1) != 0 || p.n == 0 ||
			p.n > uint64(len(free)) || p.n*page != p.size || p.base > ^uint64(0)-p.size {
			return invalid
		}
		m.epoch, m.base, m.count, m.available = p.epoch, p.base, p.n, p.n
		m.storage = p.storage
		// Allocate in ascending physical order, then reuse the hottest
		// recently released frames, with no scan on the allocation path.
		for i := uint64(0); i < m.count; i++ {
			free[i] = uint32(m.count - 1 - i)
		}
		p.free = m.available
		return 0
	}
	if p.epoch != m.epoch || m.count == 0 {
		return stale
	}
	if op == 4 {
		p.free, p.base, p.size = m.available, m.base, m.count*page
		return m.count
	}
	if p.n == 0 || p.n > batch {
		return invalid
	}
	mask := uint64(1)<<bits - 1
	switch op {
	case 2:
		if p.n > m.available {
			return noMemory
		}
		for i := uint64(0); i < p.n; i++ {
			index := free[m.available-1-i]
			if generation[index] >= (^uint64(0)>>bits)-1 {
				return overflow
			}
		}
		for i := uint64(0); i < p.n; i++ {
			m.available--
			index := free[m.available]
			generation[index]++
			p.data[i] = generation[index]<<bits | uint64(index)
		}
	case 3:
		// Invalidate as we go so duplicates and stale tokens fail. Roll
		// back generations on error, before publishing any free slots.
		for i := uint64(0); i < p.n; i++ {
			key := p.data[i]
			index := key & mask
			if index >= m.count || key>>bits&1 == 0 || generation[index] != key>>bits {
				for j := uint64(0); j < i; j++ {
					generation[p.data[j]&mask]--
				}
				return stale
			}
			generation[index]++
		}
		for i := uint64(0); i < p.n; i++ {
			free[m.available] = uint32(p.data[i] & mask)
			m.available++
		}
	default:
		return invalid
	}
	p.free = m.available
	return 0
}

var allocator pool

//export glenda_entry
func Entry(op, arg uint64) uint64 {
	if arg == 0 || arg&7 != 0 || arg > ^uint64(0)-4095 {
		return ^uint64(13)
	}
	p := (*control)(*(*unsafe.Pointer)(unsafe.Pointer(&arg)))
	if p.storage != 0 && p.storage != metadataVA {
		return invalid
	}
	return allocator.apply(op, p)
}
