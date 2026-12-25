// Package execution implements the resident fallback scheduling policy.
package execution

// Entry selects the first runnable slot in priority order. Slot zero means idle.
//
//export glenda_entry
func Entry(reason, runnable uint64) uint64 {
	if reason != 1 || runnable == 0 {
		return 0
	}
	slot := uint64(1)
	for runnable&1 == 0 {
		runnable >>= 1
		slot++
	}
	return slot
}
