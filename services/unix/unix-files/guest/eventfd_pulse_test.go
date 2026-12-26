//go:build !glendaguest

package guest

import "testing"

// Nginx signals a task completion without necessarily draining the previous
// eventfd value. Re-notify each EPOLLET input watcher independently. A write
// cannot re-enable EPOLLONESHOT or generate another output readiness edge.
func TestEventfdPulseIsolation(t *testing.T) {
	b, call := eventCalls(t)
	call(3, 34, 0, nonblock, 0, 0)
	for fd, mask := range []uint64{edge | 1, edge | 1, edge | oneShot | 1, edge | 4} {
		key := uint64(fd + 4)
		call(int64(key), 35, 0, 0, 0, 0)
		b.store64(0, mask)
		b.store64(8, key)
		call(0, 36, key, 1, 3, 0)
	}
	poll := func(key uint64, want int64) {
		t.Helper()
		call(want, 37, key, 1, 0, 0)
		if want == 1 && b.load64(8) != key {
			t.Fatal("notification delivered to wrong observer")
		}
	}
	poll(7, 1)
	for i := 0; i < 3; i++ {
		b.store64(0, 1)
		call(8, 4, 3, 8, 0, 0)
		poll(4, 1)
		poll(4, 0)
		if i == 0 {
			poll(6, 1)
		}
		poll(6, 0)
		poll(7, 0)
	}
	poll(5, 1)
	poll(5, 0)
	call(8, 3, 3, 8, 0, 0)
	if b.load64(0) != 3 {
		t.Fatal("counter did not accumulate")
	}
}
