package nginx

import (
	"context"
	"sync"
)

// The authority mutex pins descriptions, watch slots and their edge
// generations for the whole scan. Only independent, non-consuming Poll
// calls overlap. Results are applied in the original scan order, including
// EPOLLET and EPOLLONESHOT bookkeeping. No readiness survives a scan.
type pollResult struct {
	fd   uint32
	w    *watch
	d    *descriptor
	mask uint32
	err  error
}

func (a *authority) pollSet(ctx context.Context, ep *descriptor, local []byte, skipDisabled bool) []pollResult {
	set := make([]pollResult, 0, len(ep.watches))
	var remote [64]int
	count := 0
	for key, item := range ep.watches {
		fd := key.fd
		if skipDisabled && item.disabled {
			continue
		}
		r := pollResult{fd: fd, w: item}
		if fd < FirstFD {
			for i := 0; i < len(local); i += 8 {
				if le.Uint32(local[i:]) == fd {
					r.mask = le.Uint32(local[i+4:])
					break
				}
			}
		} else if r.d = key.open; r.d != nil && fd < FirstFD+64 {
			if r.d.kind == listener || r.d.kind == conn {
				remote[count] = len(set)
				count++
			} else {
				r.mask, r.err = a.ready(ctx, r.d, item.mask)
			}
		}
		set = append(set, r)
	}
	if count == 0 {
		return set
	}
	// Leave business-lane credit for the actual reads and writes. A
	// descriptor may be observed alongside the listener and other sockets.
	workers := min(4, count)
	scan := func(start int) {
		for j := start; j < count; j += workers {
			r := &set[remote[j]]
			r.mask, r.err = a.ready(ctx, r.d, r.w.mask)
		}
	}
	var group sync.WaitGroup
	for j := 1; j < workers; j++ {
		group.Go(func() { scan(j) })
	}
	scan(0)
	group.Wait()
	return set
}
