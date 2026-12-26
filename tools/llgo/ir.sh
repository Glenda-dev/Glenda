#!/usr/bin/env bash
# Call from the checkout root. The compiler path is pinned by the caller.
set -euo pipefail
llgo=$1
shift
# LLGo resolves the builder before applying -triple. Its default Linux
# table lacks loong64, so describe this native host explicitly.
host_args=()
if [[ $(uname -m) == loongarch64 ]]; then
    host_args=(-target tools/llgo/loong64-host.json)
fi
exec "$llgo" ir "${host_args[@]}" "$@"
