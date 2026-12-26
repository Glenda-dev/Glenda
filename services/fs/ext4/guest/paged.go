//go:build !glendaguest

package guest

import (
	"glenda/services/storage/blockcache"
	"sync"
	"syscall"
	"unsafe"
)

// Paged is one exclusive mount on a generation-scoped data partition.
// Its owner serializes calls with the journal on the same window.
type Paged struct {
	window *blockcache.Window
	refs   [maxInodes + 1]uint16
}
type mapping struct{ mount *Paged }

func (r region) paged() bool { return r.mount != nil }
func (r region) ptr(i uint64) unsafe.Pointer {
	if r.paged() {
		return r.mount.window.At(i)
	}
	return unsafe.Add(r.base, i)
}
func (r region) refs() *[maxInodes + 1]uint16 {
	if r.paged() {
		return &r.mount.refs
	}
	return &holds
}
func (m *Paged) disk() region {
	return region{mapping: mapping{m}, marks: m.window.Marks(), units: blockcache.Blocks}
}

// OpenInode identifies an existing, held file independently of any name.
// References counts open file descriptions. Dup aliases share one reference.
type OpenInode struct {
	Inode      uint64
	Generation uint32
	References uint16
	Unlinked   bool
}

var prepareOnce sync.Once

// MountPaged validates an already recovered disk and a complete, externally
// authorized set of retained descriptions. Unlike a cold boot, a transfer
// cannot reclaim an orphan with an outstanding FD, or adopt an unknown one.
func MountPaged(w *blockcache.Window, retained []OpenInode) (*Paged, error) {
	prepareOnce.Do(prepareCRC)
	m := &Paged{window: w}
	if _, err := m.Call(1, new([512]uint64), nil); err != nil {
		return nil, err
	}
	if err := w.Run(func() error {
		d := m.disk()
		orphans := make(map[uint64]bool)
		for _, item := range retained {
			n := item.Inode
			if n < 12 || n > d.inodeCount() || item.References == 0 || m.refs[n] != 0 {
				return syscall.EINVAL
			}
			i := d.inodeRecord(n, true)
			if i == 0 || d.short(i)&0xf000 != regular || d.word(i+100) != uint64(item.Generation) ||
				(d.short(i+26) == 0) != item.Unlinked {
				return syscall.ESTALE
			}
			bit := (n - 1) % d.ipg()
			group := block + (n-1)/d.ipg()*64
			if d.short(group+18)&1 != 0 || d.byteAt(d.word(group+4)*block+bit/8)&(1<<(bit&7)) == 0 {
				return syscall.ESTALE
			}
			if item.Unlinked {
				orphans[n] = true
			}
			m.refs[n] = item.References
		}
		for n := d.word(orphanHead); n != 0; {
			if !orphans[n] {
				return syscall.ESTALE
			}
			delete(orphans, n)
			i := d.inodeRecord(n, true)
			if d.orphanLeaf(n, i) >= block*d.limit() {
				return syscall.EIO
			}
			n = d.word(i + 20)
		}
		if len(orphans) != 0 {
			return syscall.ESTALE
		}
		return nil
	}); err != nil {
		return nil, err
	}
	return m, nil
}

func (m *Paged) UUID() (id [16]byte, err error) {
	err = m.window.Run(func() error {
		d := m.disk()
		for i := range id {
			id[i] = d.byteAt(1024 + 104 + uint64(i))
		}
		return nil
	})
	return
}

func (m *Paged) Held(n uint64) (item OpenInode, err error) {
	err = m.window.Run(func() error {
		d := m.disk()
		if n < 12 || n > d.inodeCount() || m.refs[n] == 0 {
			return syscall.EBADF
		}
		i := d.inode(n)
		if i == 0 || d.short(i)&0xf000 != regular {
			return syscall.ESTALE
		}
		item = OpenInode{n, uint32(d.word(i + 100)), m.refs[n], d.short(i+26) == 0}
		return nil
	})
	return
}

// Call supplies the existing leaf's checked arguments, never guest pointers.
func (m *Paged) Call(op uint64, p *[512]uint64, buf []byte) (result uint64, err error) {
	err = m.window.Run(func() error {
		b := region{base: unsafe.Pointer(unsafe.SliceData(buf))}
		r := dispatch(op, p, m.disk(), blockcache.Bytes, b, uint64(len(buf)))
		if int64(r) < 0 {
			return syscall.Errno(-r)
		}
		result = r
		return nil
	})
	return
}
