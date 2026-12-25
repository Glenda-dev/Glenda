package execution

// Identity binds a reservation to a single execution instance on one CPU.
type Identity struct {
	Object, Generation, CPU, CPUEpoch uint64
}

// Fact is an authoritative snapshot from the core. Sequence changes on
// transitions. Only ready threads without ordinary permits can run here.
type Fact struct {
	Identity
	Sequence              uint64
	Ready, OrdinaryPermit bool
}

// Reservation is owned by the local scheduler. Calls must be serialized by
// its single writer. An outstanding grant survives period boundaries until
// settlement, so unused time cannot leak into the next period.
type Reservation struct {
	owner                                 Identity
	start, period, limit, remaining, debt uint64
	last, sequence, pending               uint64
}

// Reserve initializes a preauthorized fallback reservation. The caller
// establishes CPU capacity and authority before making the reservation.
func Reserve(owner Identity, start, period, limit uint64) (Reservation, bool) {
	if owner.Object == 0 || owner.Generation == 0 || owner.CPUEpoch == 0 ||
		limit == 0 || limit > period || start+period < start {
		return Reservation{}, false
	}
	return Reservation{owner: owner, start: start, period: period, limit: limit, remaining: limit}, true
}

// Grant is a proposal. The core must revalidate the full identity and
// sequence before accepting it. A rejected proposal settles with zero cost.
type Grant struct {
	ID, Sequence, Nanoseconds, ValidUntil uint64
}

// Plan grants up to the remaining share of the current period.
// The caller supplies monotonic time in nanoseconds and a fresh snapshot.
func (r *Reservation) Plan(now uint64, f Fact) (Grant, bool) {
	if r.pending != 0 || r.period == 0 || now < r.start ||
		f.Identity != r.owner || !f.Ready || f.OrdinaryPermit ||
		f.Sequence <= r.sequence || r.last == ^uint64(0) {
		return Grant{}, false
	}
	if elapsed := (now - r.start) / r.period; elapsed > 0 {
		// The product is bounded by now-start because limit <= period.
		r.start += elapsed * r.period
		credit := elapsed * r.limit
		if credit < r.debt {
			r.debt -= credit
			r.remaining = 0
		} else {
			r.remaining = min(r.limit, credit-r.debt)
			r.debt = 0
		}
	}
	end := r.start + r.period
	if end <= now || r.remaining == 0 {
		return Grant{}, false
	}
	r.last++
	r.pending = min(r.remaining, end-now)
	r.sequence = f.Sequence
	return Grant{r.last, r.sequence, r.pending, end}, true
}

// Settle accounts for a grant exactly once. Overrun consumes future credit.
// Rejected proposals leave the snapshot reusable with a fresh decision ID.
func (r *Reservation) Settle(id, spent uint64, accepted bool) bool {
	if r.pending == 0 || id != r.last || (!accepted && spent != 0) {
		return false
	}
	if !accepted {
		r.sequence--
	}
	if spent > r.remaining {
		r.debt = spent - r.remaining
		r.remaining = 0
	} else {
		r.remaining -= spent
	}
	r.pending = 0
	return true
}
