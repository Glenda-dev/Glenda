"""Check negated safety lemmas over mathematical integers with Z3."""
from z3 import And, Ints, Not, Or, Solver, sat, unsat


def prove(name, assumptions, claim):
    s = Solver()
    s.add(*assumptions)
    if s.check() != sat:
        raise RuntimeError(f"{name}: inconsistent premises or unknown")
    s.add(Not(claim))
    result = s.check()
    if result != unsat:
        raise RuntimeError(f"{name}: {s.model() if result == sat else result}")
    print(f"{name}: unsat")


# Half-open, nonempty intervals in one parent. Pick an arbitrary existing
# interval strictly before the predecessor, the predecessor itself, the
# successor, or one after it. Missing neighbors make that side empty.
a, b, x, y, p, q, r, t = Ints("a b x y p q r t")
bounds = [0 <= a, a < b, b < 2**64, 0 <= x, x < y, y < 2**64]
left = [0 <= p, p < q, p < a, q <= a,
        Or(And(x == p, y == q), y <= p)]
right = [a <= r, r < t, t < 2**64, b <= r,
         Or(And(x == r, y == t), t <= x)]
for side, constraints in [("left", left), ("right", right)]:
    prove(f"retype/{side}", bounds + constraints, Or(y <= a, b <= x))

# Inductive reservation invariant for the ordinary ring. Event sequence
# starts at one. Each accepted request reserves one eventual publication.
h, k, f, e, n = Ints("head ack tail event capacity")
limit = 2**64 - 1


def invariant(head, ack, tail, event):
    return And(0 <= ack, ack <= tail, tail <= head, head <= limit,
               head - ack <= n, event == tail + 1,
               event + (head - tail) <= limit)


domain = [8 <= n, n <= 4096]
pre = domain + [invariant(h, k, f, e)]
prove("cq/init", domain, invariant(0, 0, 0, 1))
prove("cq/submit", pre + [h - k < n, h < limit, limit - e > h - f],
      invariant(h + 1, k, f, e))
prove("cq/publish", pre + [f < h],
      And(f - k < n, invariant(h, k, f + 1, e + 1)))
(new,) = Ints("new")
prove("cq/ack", pre + [k <= new, new <= f], invariant(h, new, f, e))
