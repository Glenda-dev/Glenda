//go:build glendasmp

// Exit while locked to make Go retire the M, then require a different
// logical thread for every iteration. Verify physical stack reuse from
// the supervisor's prepared and exit records, not from a recycled slot.
package main

import (
	"runtime"
	"strconv"
	"time"
)

const rounds = 128

func retire(ids chan<- uint64) {
	runtime.LockOSThread()
	ids <- runtime.GlendaThread()
	// Deliberately no UnlockOSThread. Go will terminate this M.
}

// m0 cannot exit through Thread.exit. Keep it out of the worker pool.
func init() { runtime.LockOSThread() }

func main() {
	defer runtime.UnlockOSThread()
	owner := runtime.GlendaThread()
	ids := make(chan uint64)
	var seen [rounds]uint64
	for i := range seen {
		go retire(ids)
		id := <-ids
		if id == 0 || id == owner {
			panic("invalid carrier")
		}
		for _, prior := range seen[:i] {
			if prior == id {
				panic("reused thread identity")
			}
		}
		seen[i] = id
	}
	// A successful channel handoff can precede Thread.exit. Wait for all
	// terminal receipts, including the last M, before group teardown.
	deadline := time.Now().Add(10 * time.Second)
	for _, id := range seen {
		for !runtime.GlendaThreadReaped(id) {
			if time.Now().After(deadline) {
				panic("missing terminal thread status")
			}
			time.Sleep(time.Millisecond)
		}
	}
	for i := 0; i < len(seen); i += 16 {
		line := "GO_CHURN_IDS offset=" + strconv.Itoa(i)
		for _, id := range seen[i : i+16] {
			line += " " + strconv.FormatUint(id, 10)
		}
		print(line + "\n")
	}
	print("GO_CHURN count=" + strconv.Itoa(len(seen)) + " first=" + strconv.FormatUint(seen[0], 10) + " last=" + strconv.FormatUint(seen[rounds-1], 10) + " unique=" + strconv.Itoa(rounds) + "\n")
}
