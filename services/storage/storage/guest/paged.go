//go:build !glendaguest

package guest

import (
	"glenda/services/storage/blockcache"
	"sync"
	"syscall"
	"unsafe"
)

type mapping struct{ journalState *Journal }
type Journal struct {
	window          *blockcache.Window
	layout          geometry
	frozen, pending bool
}

func (d volume) binding() *geometry {
	if d.paged() {
		return &d.journalState.layout
	}
	// Direct native CallVolume loans are unrelated byte slices with no
	// mount handle. They validate their own metadata before each transfer.
	return nil
}

func (d volume) paged() bool { return d.journalState != nil }
func (d volume) ptr(pos uint64) unsafe.Pointer {
	if d.paged() {
		return d.journalState.window.At(pos)
	}
	return unsafe.Add(d.base, pos)
}
func (d volume) flags() (*bool, *bool) {
	if d.paged() {
		return &d.journalState.frozen, &d.journalState.pending
	}
	return &frozen, &pendingClean
}
func (d volume) io(op, pos, n uint64) uint64 {
	if !d.paged() {
		return call(d.gate, 6, op, pos, n, 0, 0)
	}
	d.journalState.window.Transfer(op, pos, n)
	return 0
}

var checksumOnce sync.Once

// Recover validates the fixed 224 MiB data partition and replays a committed
// JBD2 transaction before any ext4 operation may observe it. Each returned
// handle has its own checkpoint state, independent of the resident gateway.
func Recover(w *blockcache.Window) (*Journal, error) {
	checksumOnce.Do(prepareChecksum)
	j := &Journal{window: w, frozen: true}
	if err := j.apply(1); err != nil {
		return nil, err
	}
	return j, nil
}

func (j *Journal) apply(op uint64) error {
	return j.window.Run(func() error {
		d := volume{mapping: mapping{j}, marks: j.window.Marks()}
		if r := dispatch(op, d, blockcache.Bytes); r != 0 {
			return syscall.Errno(-r)
		}
		return nil
	})
}

// Checkpoint always flushes the device. A clean unmount also requires the
// ext4 orphan chain to be empty and retires the recovery bit on disk.
func (j *Journal) Checkpoint(unmount bool) error {
	if unmount {
		return j.apply(2)
	}
	return j.apply(4)
}
