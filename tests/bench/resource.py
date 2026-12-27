#!/usr/bin/env python3
"""Compare bound branch access and duplicate CONTROL registration at several table sizes."""

from pathlib import Path

from paired import Comparison, main

CASE = Comparison(
    package=Path("services/management/control"), source="resource.go", fixture="resource_bench_test.go",
    prefix="BenchmarkBranch", bench="BenchmarkBranch(Access|Receipt)$",
    names=(tuple(f"Access/branches={n}" for n in (1, 128, 4096, 100000)) +
           tuple(f"Receipt/branches={n}" for n in (1, 4096, 100000))),
    revision="970231a95a7e213259766d71aad1dfb92f1b1076", omit=("resource_order_test.go",),
)

if __name__ == "__main__":
    main(CASE, __doc__)
