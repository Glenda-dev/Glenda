// Package platform implements storage and networking for the signed node.
package platform

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"io"
)

// Disk is the local, flushable block volume of this node.
type Disk interface {
	io.ReaderAt
	io.WriterAt
	Sync() error
}

// Store alternates two 4 MiB regions at the start of the local control
// volume. The data flush precedes the publication sector and its flush.
// A corrupted published head is never treated as permission to bootstrap.
type Store struct {
	Disk           Disk
	base           int64
	stride         int
	generation     uint64
	loaded, failed bool
}

const bank = 4 << 20
const header = 512

var badState = errors.New("invalid node control record")
var le = binary.LittleEndian

// PortStore isolates the route decision journal at 20..24 MiB.
// Its two 2 MiB banks cannot address a membership or a volume record.
func PortStore(d Disk) *Store { return &Store{Disk: d, base: 20 << 20, stride: 2 << 20} }

func (s *Store) Load() ([]byte, error) {
	if s.stride == 0 {
		s.stride = bank
	}
	if s.Disk == nil {
		return nil, badState
	}
	if s.failed {
		return nil, badState
	}
	s.failed = true
	// The owner may first inspect an area to choose Fresh, then open the
	// journal. Re-validate the selectors and fail closed on a changed epoch.
	var selected []byte
	var newest uint64
	for i := range 2 {
		var h [header]byte
		base := s.base + int64(i*s.stride)
		if n, err := s.Disk.ReadAt(h[:], base); err != nil || n != header {
			return nil, badState
		}
		if h == [header]byte{} {
			continue
		}
		generation := le.Uint64(h[8:])
		size := le.Uint64(h[16:])
		sum := sha256.Sum256(h[:56])
		if string(h[:8]) != "GND1\x01\x00\x00\x00" || generation == 0 || int(generation&1) != i || size == 0 || size > uint64(s.stride-header) ||
			!bytes.Equal(h[56:88], sum[:]) || !bytes.Equal(h[88:], make([]byte, header-88)) {
			return nil, badState
		}
		if generation > newest {
			newest = generation
			selected = h[:]
		}
	}
	if s.loaded && newest != s.generation {
		return nil, badState
	}
	s.generation = newest
	var data []byte
	if selected != nil {
		data = make([]byte, le.Uint64(selected[16:]))
		off := s.base + int64(s.generation&1)*int64(s.stride) + header
		if n, err := s.Disk.ReadAt(data, off); err != nil || n != len(data) {
			return nil, badState
		}
		sum := sha256.Sum256(data)
		if !bytes.Equal(selected[24:56], sum[:]) {
			return nil, badState
		}
	}
	s.loaded = true
	s.failed = false
	return data, nil
}
func (s *Store) Save(data []byte) error {
	if !s.loaded || s.failed || len(data) == 0 || len(data) > s.stride-header || s.generation == ^uint64(0) {
		return badState
	}
	s.failed = true
	gen := s.generation + 1
	base := s.base + int64(gen&1)*int64(s.stride)
	var h [header]byte
	copy(h[:], "GND1\x01")
	le.PutUint64(h[8:], gen)
	le.PutUint64(h[16:], uint64(len(data)))
	hash := sha256.Sum256(data)
	copy(h[24:], hash[:])
	hash = sha256.Sum256(h[:56])
	copy(h[56:], hash[:])
	for _, part := range []struct {
		buf    []byte
		offset int64
	}{{data, base + header}, {h[:], base}} {
		n, err := s.Disk.WriteAt(part.buf, part.offset)
		if err != nil {
			return err
		}
		if n != len(part.buf) {
			return io.ErrShortWrite
		}
		if err = s.Disk.Sync(); err != nil {
			return err
		}
	}
	s.generation = gen
	s.failed = false
	return nil
}
