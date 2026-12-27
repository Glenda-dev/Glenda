#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")"/../../..
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rustc --edition=2024 --crate-name glenda_core --crate-type=rlib kernel/core/src/lib.rs -o "$tmp/libglenda_core.rlib"
rustc --edition=2024 --test tests/virtualization/khi/packet_test.rs --extern glenda_core="$tmp/libglenda_core.rlib" -o "$tmp/packet"
"$tmp/packet"
clang -O2 -Wall -Wextra -Werror -fno-strict-aliasing -fsanitize=undefined,address \
    -Iruntime/khi tests/virtualization/khi/export_test.c -o "$tmp/export"
"$tmp/export"
clang -O2 -pthread -Wall -Wextra -Werror -fno-strict-aliasing -fsanitize=undefined,address \
    -Iruntime/khi tests/virtualization/khi/producers.c runtime/khi/khi.c -o "$tmp/producers"
"$tmp/producers"
clang -O2 -Wall -Wextra -Werror -fsanitize=undefined,address \
    -Iruntime/khi tests/virtualization/khi/boot_test.c runtime/khi/khi.c -o "$tmp/boot"
"$tmp/boot"
