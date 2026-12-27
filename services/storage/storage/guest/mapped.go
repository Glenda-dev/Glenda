//go:build glendaguest

package guest

import "unsafe"

// The LLGo leaf has exactly one resident grant and a fixed driver gate.
type mapping struct{}

func (d volume) paged() bool                   { return false }
func (d volume) ptr(pos uint64) unsafe.Pointer { return unsafe.Add(d.base, pos) }
func (d volume) flags() (*bool, *bool)         { return &frozen, &pendingClean }
func (d volume) io(op, pos, n uint64) uint64   { return call(d.gate, 6, op, pos, n, 0, 0) }

// One serialized resident grant per service instance. Recovery is the
// only operation that can establish a new immutable layout.
var mountedLayout geometry

func (d volume) binding() *geometry { return &mountedLayout }
