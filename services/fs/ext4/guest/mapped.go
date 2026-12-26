//go:build glendaguest

package guest

import "unsafe"

type mapping struct{}

func (r region) paged() bool                  { return false }
func (r region) ptr(i uint64) unsafe.Pointer  { return unsafe.Add(r.base, i) }
func (r region) refs() *[maxInodes + 1]uint16 { return &holds }
