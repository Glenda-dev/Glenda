"""Measure guest monotonic intervals from the Native pthread contention probe."""


def audit(one, rows, check):
    def distribution(values, elapsed):
        values.sort()
        n = len(values)
        check(values[-1] <= elapsed, "wait exceeds complete phase")
        return dict(
            elapsed_ns=elapsed,
            operations=n,
            ops_per_second=round(n * 1e9 / elapsed, 2),
            mean_wait_ns=round(sum(values) / n),
            p50_wait_ns=values[(n - 1) // 2],
            p95_wait_ns=values[(95 * n - 1) // 100],
            max_wait_ns=values[-1],
        )

    check(
        len(rows("sync elapsed .*")) == 2 and len(rows("sync worker .*")) == 8, "unexpected samples"
    )
    lock_ns = hand_ns = 0
    lock, hand, rounds = [], [], []
    for r in range(2):
        start, split, end, digest = map(int, one(rf"sync elapsed {r} (\d+) (\d+) (\d+) (\d+)"))
        check(
            0 < start < split < end and digest == 2320498688,
            "invalid timing or protected arithmetic",
        )
        lock_ns += split - start
        hand_ns += end - split
        total, participants = [], []
        for i in range(4):
            values = list(map(int, one(rf"sync worker {r} {i} ([0-9 ]+)")[0].split()))
            check(len(values) == 82 and values[0] <= 32, "worker sample count")
            busy, sleeps = values[:2]
            order = values[2:66:2]
            check(order == sorted(order), "nonmonotonic worker order")
            samples, waits = values[3:66:2], values[66:]
            check(
                max(samples) <= split - start and max(waits) <= end - split,
                "invalid phase interval",
            )
            check(sleeps > 0, "condition wait missing")
            total.extend(order)
            lock.extend(samples)
            hand.extend(waits)
            participants.append(
                dict(
                    first_half=sum(x < 64 for x in order),
                    longest_gap=max(b - a - 1 for a, b in zip([-1] + order, order)),
                    busy=busy,
                    cond_waits=sleeps,
                    max_lock_ns=max(samples),
                    max_turn_ns=max(waits),
                )
            )
        check(sorted(total) == list(range(128)), "duplicate or missing critical section")
        fair = 64**2 / (4 * sum(p["first_half"] ** 2 for p in participants))
        rounds.append(
            dict(
                start_ns=start,
                split_ns=split,
                end_ns=end,
                first_half_jain=round(fair, 6),
                workers=participants,
            )
        )
    return dict(lock=distribution(lock, lock_ns), turn=distribution(hand, hand_ns), rounds=rounds)
