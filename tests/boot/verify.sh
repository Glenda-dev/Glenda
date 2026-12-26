#!/usr/bin/env bash
# Re-run the boot regression for the legacy pair or all three ISAs against provisioned offline
# toolchains, LLGo, GenFw and the independently prepared Alpine baselines.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
arches=(riscv64 aarch64)
if [[ $# == 1 && $1 == --amd64 ]]; then
    arches+=(x86_64)
elif (( $# )); then
    echo "usage: $0 [--amd64]" >&2
    exit 2
fi
export GLENDA_TEST_ARCHES="${arches[*]}"
debug=()
release=()
reverse=()
for arch in "${arches[@]}"; do
    debug+=("$arch-uefi")
    release+=("$arch-uefi-release")
    reverse=("$arch-uefi" "${reverse[@]}")
    if [[ ! -f target/alpine/$arch/base.ext4 ]]; then
        echo "Prepare $arch with python3 tools/alpine/rootfs.py $arch" >&2
        exit 3
    fi
    cargo xtask --offline --config "$arch-uefi-base" build
done
cargo xtask --offline media "${debug[@]}" --test --disk target/alpine
# Reassemble with the opposite argument order after a real firmware run.
# The whole GPT/ESP, including FAT directory timestamps, must be identical.
expected=$(sha256sum target/image/glenda-uefi/debug/universal/glenda.img)
cargo xtask --offline media "${reverse[@]}"
sha256sum --check - <<<"$expected"
python3 tests/boot/media.py --negative --topology
cargo xtask --offline media "${release[@]}" --test --disk target/alpine
python3 -B -m unittest discover -s tests/boot -p 'test_*.py'
python3 tests/boot/debug.py "${arches[@]}"
python3 tests/boot/reports.py
