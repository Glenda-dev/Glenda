//go:build glendaguest

package guest

// Only successful opens can satisfy the rendezvous. A new epoch is a
// wakeup hint; unix-files rechecks the inode and peer sequence.
var fifoEpoch uint64

func (p *page) openAt(t *task, dir, path, flags, mode uint64) int64 {
	var rc int64
	if t.fifoPending {
		rc = p.files(1, 0, 1<<63, 0, 0)
	} else {
		n := p.path(path)
		if n < 0 {
			return n
		}
		if n == 0 {
			return -2
		}
		rc = p.files(1, uint64(int64(int32(dir))), uint64(uint32(flags)), uint64(n), mode&^t.mask)
	}
	if rc != -512 {
		t.fifoPending = false
		if rc >= 0 {
			fifoEpoch++
		}
		return rc
	}
	t.fifoPending, t.fifoEpoch = true, fifoEpoch
	rc = p.park(t)
	if !t.blocked {
		p.abandonWait(t)
	}
	return rc
}
