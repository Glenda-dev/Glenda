#!/bin/sh
set -eu
cd "$(dirname "$0")/../../.."
out="$PWD/target/verification"
mkdir -p "$out"
export TMPDIR="$out" UV_CACHE_DIR="$out/cache"
if [ ! -d "$out/deps/z3_solver-4.15.4.0.dist-info" ]; then
    uv pip install --target "$out/deps" z3-solver==4.15.4.0
fi
PYTHONPATH="$out/deps" python3 -B verify/kernel/core/prove.py
