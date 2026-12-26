#!/usr/bin/env bash
# Rebuild one committed source tree twice, sharing only tool caches and one
# fresh per-test development key. Never publish the key or either build tree.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
root=$(pwd -P)
rev=$(git rev-parse --verify HEAD)
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
for tool in llgo tools; do
    test -d "target/host/$tool" || { echo "Prepare target/host/$tool first" >&2; exit 2; }
done
work=$(mktemp -d "$root/target/media-repro.XXXXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/keys"
echo "Building $rev"
for name in short "a second tree with spaces"; do
    p="$work/$name"
    mkdir -p "$p/target/host"
    git archive "$rev" | tar -xf - -C "$p"
    ln -s "$work/keys" "$p/target/host/keys"
    for tool in llgo tools; do
        ln -s "$root/target/host/$tool" "$p/target/host/$tool"
    done
    (
        cd "$p"
        cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine
        cd target
        test "$(find bin -name kernel.elf -type f | wc -l)" -eq 3
        test "$(find bin -name module.elf -type f | wc -l)" -eq 72
        test "$(find image -name 'BOOT*.EFI' -type f | wc -l)" -eq 3
        test -s image/glenda-alpine/release/universal/glenda.img
        find image/glenda-alpine/release/universal bin -type f -print0 |
            LC_ALL=C sort -z | xargs -0 sha256sum >identity
    )
done
first="$work/short/target"
second="$work/a second tree with spaces/target"
diff -u "$first/identity" "$second/identity"
diff -qr "$first/bin" "$second/bin"
diff -qr "$first/image" "$second/image"
echo "Identical files $(wc -l <"$first/identity")"
grep -E '/(glenda.img|kernel.fatelf)$' "$first/identity"
