#!/usr/bin/env bash
# Re-run the complete two-ISA boot regression against provisioned offline
# toolchains, LLGo, GenFw and the independently prepared Alpine baselines.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
for arch in riscv64 aarch64; do
    if [[ ! -f target/alpine/$arch/base.ext4 ]]; then
        echo "Prepare $arch with python3 tools/alpine/rootfs.py $arch" >&2
        exit 3
    fi
    cargo xtask --offline --config "$arch-uefi-base" build
done
cargo xtask --offline media riscv64-uefi aarch64-uefi --test --alpine
# Reassemble with the opposite argument order after a real firmware run.
# The whole GPT/ESP, including FAT directory timestamps, must be identical.
expected=$(sha256sum target/image/glenda-uefi/debug/universal/glenda.img)
cargo xtask --offline media aarch64-uefi riscv64-uefi
sha256sum --check - <<<"$expected"
python3 tests/boot/media.py --negative --topology
cargo xtask --offline media riscv64-uefi-release aarch64-uefi-release --test --alpine
python3 tests/boot/debug.py
python3 tests/boot/reports.py
