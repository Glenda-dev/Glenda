//go:build !glendaguest

package vfs

import (
	"encoding/binary"
	"maps"
	"math"
	"slices"
	"syscall"

	ext4 "glenda/services/fs/ext4/guest"
	"glenda/services/storage/blockcache"
)

// The outer ownership protocol binds the object, generation, authenticated
// peers, operation and digest. GEO2 is the canonical inner representation.
// The first FD of each description represents all of its aliases. Nothing
// in these records contains an address, a path, or a cached data page.
const (
	OpenSchema = "glenda.ext4.OpenFile@2.0.0"
	maxFDs     = 192
	headerSize = 24
	rowSize    = 48
)

type row struct {
	FD, First, Generation, Unlinked uint32
	Inode, Offset, Start, End       uint64
}

func TransferBytes(fds int) int { return headerSize + fds*rowSize }

func (m *Writable) Seal() ([]byte, error) {
	if m.sealed {
		return nil, syscall.ESTALE
	}
	id, err := m.disk.UUID()
	if err != nil {
		return nil, err
	}
	size := TransferBytes(len(m.files))
	record := make([]byte, 0, size)
	record = append(record, "GEO2"...)
	record = binary.LittleEndian.AppendUint32(record, uint32(len(m.files)))
	record = append(record, id[:]...)
	groups := make(map[*openFile]uint32)
	for _, fd := range slices.Sorted(maps.Keys(m.files)) {
		f := m.files[fd]
		first, ok := groups[f]
		if !ok {
			groups[f] = fd
			first = fd
		}
		held, err := m.disk.Held(f.inode)
		if err != nil {
			return nil, err
		}
		r := row{FD: fd, First: first, Generation: held.Generation, Inode: f.inode, Offset: f.offset, Start: f.start, End: f.end}
		if held.Unlinked {
			r.Unlinked = 1
		}
		record, err = binary.Append(record, binary.LittleEndian, r)
		if err != nil {
			return nil, err
		}
	}
	if !ValidTransfer(record) {
		return nil, syscall.EINVAL
	}
	if err = m.Sync(); err != nil {
		return nil, err
	}
	m.sealed = true
	return record, nil
}

type transfer struct {
	id    [16]byte
	files map[uint32]*openFile
	held  []ext4.OpenInode
}

func decodeFiles(b []byte) (*transfer, error) {
	if len(b) < headerSize || string(b[:4]) != "GEO2" {
		return nil, syscall.EINVAL
	}
	count := int(binary.LittleEndian.Uint32(b[4:]))
	if count > maxFDs || len(b) != TransferBytes(count) {
		return nil, syscall.EINVAL
	}
	t := &transfer{id: [16]byte(b[8:24]), files: make(map[uint32]*openFile), held: make([]ext4.OpenInode, 0, count)}
	if t.id == ([16]byte{}) {
		return nil, syscall.EINVAL
	}
	heads := make(map[uint32]row)
	byInode := make(map[uint64]int)
	var prev uint32
	for i := 0; i < count; i++ {
		var r row
		n, err := binary.Decode(b[headerSize+i*rowSize:], binary.LittleEndian, &r)
		if err != nil || n != rowSize || r.FD > math.MaxInt32 || i > 0 && r.FD <= prev || r.Unlinked > 1 ||
			r.Inode < 12 || r.Inode > 65536 || r.Offset > math.MaxInt64 || r.End > math.MaxInt64 ||
			(r.Start != 0 || r.End != 0) && r.Start >= r.End {
			return nil, syscall.EINVAL
		}
		prev = r.FD
		if r.First != r.FD {
			first, ok := heads[r.First]
			first.FD = r.FD
			if !ok || first != r {
				return nil, syscall.EINVAL
			}
			f := t.files[r.First]
			f.refs++
			t.files[r.FD] = f
			continue
		}
		if index, ok := byInode[r.Inode]; ok {
			h := &t.held[index]
			if h.Generation != r.Generation || h.Unlinked != (r.Unlinked != 0) {
				return nil, syscall.EINVAL
			}
			h.References++
		} else {
			byInode[r.Inode] = len(t.held)
			t.held = append(t.held, ext4.OpenInode{Inode: r.Inode, Generation: r.Generation, References: 1, Unlinked: r.Unlinked != 0})
		}
		if r.End > 0 {
			for _, other := range heads {
				if r.Inode == other.Inode && r.Start < other.End && r.End > other.Start {
					return nil, syscall.EINVAL
				}
			}
		}
		heads[r.FD] = r
		t.files[r.FD] = &openFile{inode: r.Inode, offset: r.Offset, start: r.Start, end: r.End, refs: 1}
	}
	return t, nil
}

// ValidTransfer performs structural admission while B has no writer grant.
func ValidTransfer(record []byte) bool { _, err := decodeFiles(record); return err == nil }

// AdoptWritable requires the committed writer grant. Validate every reference
// against the recovered disk before making even the first descriptor usable.
func AdoptWritable(dev blockcache.Device, record []byte) (*Writable, error) {
	t, err := decodeFiles(record)
	if err != nil {
		return nil, err
	}
	m, err := mountWritable(dev, t.id, t.held)
	if err != nil {
		return nil, err
	}
	m.files = t.files
	return m, nil
}
