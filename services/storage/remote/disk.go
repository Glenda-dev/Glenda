package remote

import (
	"crypto/sha256"
	"glenda/services/management/control"
	"io"
)

const (
	DataStart int64 = 32 << 20
	DataBytes int64 = 224 << 20

	headerSize = 4096
)

type region struct{ Volume }

func (r region) ReadAt(p []byte, off int64) (int, error) {
	if off < 0 || off > DataBytes-int64(len(p)) {
		return 0, io.EOF
	}
	return r.Volume.ReadAt(p, DataStart+off)
}
func (r region) WriteAt(p []byte, off int64) (int, error) {
	if off < 0 || off > DataBytes-int64(len(p)) {
		return 0, io.ErrShortWrite
	}
	return r.Volume.WriteAt(p, DataStart+off)
}

// The exercise uses one independent responsibility per node, two slots
// in [8,16) MiB. Invalidate reuse, write payload, then publish selector.
// Each boundary is forced. An ambiguous selector fails closed on recovery.
type stable struct {
	meter       *meter
	v           Volume
	seq         uint64
	start, slot int64
}

func (d *stable) Load() ([]byte, error) {
	d.seq = 0
	var result []byte
	for i := int64(0); i < 2; i++ {
		off := d.start + i*d.slot
		var h [headerSize]byte
		if n, e := d.v.ReadAt(h[:], off); e != nil || n != len(h) {
			return nil, control.ErrDisk
		}
		if h == ([headerSize]byte{}) {
			continue
		}
		if string(h[:4]) != "GRS1" || sha256.Sum256(h[:48]) != [32]byte(h[48:80]) {
			return nil, control.ErrDisk
		}
		length, seq := le.Uint32(h[4:]), le.Uint64(h[8:])
		if length == 0 || int64(length) > d.slot-headerSize || seq == 0 || seq%2 != uint64(i) {
			return nil, control.ErrDisk
		}
		if seq < d.seq {
			continue
		}
		b := make([]byte, (length+511)&^511)
		if n, e := d.v.ReadAt(b, off+headerSize); e != nil || n != len(b) || sha256.Sum256(b[:length]) != [32]byte(h[16:48]) {
			return nil, control.ErrDisk
		}
		result = b[:length]
		d.seq = seq
	}
	return result, nil
}
func (d *stable) write(b []byte, off int64) error {
	if n, e := d.v.WriteAt(b, off); e != nil || n != len(b) {
		return control.ErrDisk
	}
	if err := d.v.Sync(); err != nil {
		return err
	}
	if d.meter != nil {
		d.meter.syncs.Add(1)
	}
	return nil
}
func (d *stable) Save(b []byte) error {
	if len(b) == 0 || int64(len(b)) > d.slot-headerSize || d.seq == ^uint64(0) {
		return control.ErrDisk
	}
	seq := d.seq + 1
	off := d.start + int64(seq%2)*d.slot
	var h [headerSize]byte
	if err := d.write(h[:], off); err != nil {
		return err
	}
	data := make([]byte, (len(b)+511)&^511)
	copy(data, b)
	if err := d.write(data, off+headerSize); err != nil {
		return err
	}
	copy(h[:], "GRS1")
	le.PutUint32(h[4:], uint32(len(b)))
	le.PutUint64(h[8:], seq)
	sum := sha256.Sum256(b)
	copy(h[16:], sum[:])
	sum = sha256.Sum256(h[:48])
	copy(h[48:], sum[:])
	if err := d.write(h[:], off); err != nil {
		return err
	}
	d.seq = seq
	if d.meter != nil {
		d.meter.saves.Add(1)
	}
	return nil
}

// CutStore reserves one isolated two-slot journal for the cluster fault
// workload. It cannot select the membership, control or ext4 regions.
func CutStore(v Volume, index uint64) (control.Disk, error) {
	if v == nil || index >= 28 {
		return nil, control.ErrInvalid
	}
	return &stable{v: v, start: (24 << 20) + int64(index)*(256<<10), slot: 128 << 10}, nil
}
