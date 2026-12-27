#!/usr/bin/env python3
"""Compare Portal receiver bookkeeping on one CPU and retain all paired measurements."""

from pathlib import Path

from paired import Comparison, main

CASE = Comparison(
    package=Path("services/network/portal"), source="bulk.go", fixture="bulk_bench_test.go",
    prefix="BenchmarkTransfer", bench="BenchmarkTransfer(History|Lifecycle)$",
    names=("History/records=1", "History/records=128", "History/records=1024",
           "History/records=4096", "Lifecycle"),
    revision="3561e25599b9d8d4f34a424a6025ec6a0f61fa40", omit=("bulk_reuse_test.go",),
)

if __name__ == "__main__":
    main(CASE, __doc__)
