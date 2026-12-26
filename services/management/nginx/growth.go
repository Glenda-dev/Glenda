package nginx

import (
	"context"
	"errors"
	"syscall"

	"glenda/services/management/control"
	m "glenda/services/management/control/migration"
)

// The address selected by the supervisor is provisional until the
// participants have confirmed preparation or drain and committed 63.
type memoryPlatform interface {
	m.Growth
	GrowthPlan(ticket uint64) ([4]uint64, error)
}

func (x *Movement) Map(ctx context.Context, ticket uint64) (uint64, uint64, error) {
	if !x.ready.Load() || x.s.cfg.Local != 1 || !x.s.cfg.Admit() {
		return 0, 13, nil
	}
	p, ok := x.local.(memoryPlatform)
	if !ok {
		return 0, 0, control.ErrDenied
	}
	x.growth.Lock()
	defer x.growth.Unlock()
	region, e := p.GrowthPlan(ticket)
	if e != nil {
		if errors.Is(e, syscall.ENOMEM) {
			return 0, 12, nil
		}
		if errors.Is(e, syscall.EINVAL) {
			return 0, 22, nil
		}
		return 0, 0, e
	}
	action := "map"
	value := region[0]
	if region[2] == 0 {
		action, value = "unmap", 0
		region[2] = 3
		e = x.moves[4].Unmap(ctx, region)
	} else {
		e = x.moves[4].Grow(ctx, region)
	}
	if e != nil {
		// An unknown result cannot be translated to ENOMEM or retried as
		// a different allocation. Leave the original B2 operation parked.
		return 0, 0, e
	}
	x.s.cfg.Log("GLENDA:WEB %s-published tid=3 ticket=%d va=%#x bytes=%d seq=%d", action, ticket, region[0], region[1], x.moves[4].MapSequence())
	return value, 0, nil
}
