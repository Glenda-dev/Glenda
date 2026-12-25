// Package probe forces a pointer to stay live across a channel suspension.
package probe

var input chan uint64

func Receive(p *uint64) uint64 {
	return <-input + *p
}
