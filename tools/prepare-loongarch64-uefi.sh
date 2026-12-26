#!/usr/bin/env bash
# Install only the tested pflash pair. The package digest is pinned from
# Debian's signed sid archive. No maintainer script is executed.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
if [[ -f $here/run.py && -f $here/qemu_platform.py ]]; then
    base=$here/firmware
else
    base=$(cd "$here/.." && pwd)/target/host/firmware
fi
firmware=$base/loongarch64
package=qemu-efi-loongarch64_2026.11+ds-1_all.deb
digest=7fd12d2f24cd50d4aaf53c9ace88d68d75b24774acc98da7838760d64b658675
check_pair() (
    cd "$1"
    sha256sum --check --strict <<'SUMS'
72ea2fc5ab35ced697fae2cd6013c9a97b97defc756ee4397bb6c266ce7a15a1  QEMU_EFI.fd
adbfcb31d6470ef090220baeb53559e26323b6cfb5e7614f879e89608a3ed748  QEMU_VARS.fd
SUMS
)
if (( $# > 1 )); then
    echo "usage: $0 [--offline | /path/to/$package]" >&2
    exit 2
fi
if [[ -d $firmware ]]; then
    check_pair "$firmware"
    exit 0
fi
mkdir -p "$base"
work=$(mktemp -d "$base/.loong.XXXXXXXX")
trap 'rm -f -- "$work/package.deb" "$work/QEMU_EFI.fd" "$work/QEMU_VARS.fd"; rmdir -- "$work"' EXIT
case "${1:-}" in
    --offline) echo "missing $firmware, supply $package or run online" >&2; exit 1 ;;
    "") curl --fail --location --retry 3 --proto '=https' --output "$work/package.deb" \
            "https://deb.debian.org/debian/pool/main/e/edk2/$package" ;;
    *) cp -- "$1" "$work/package.deb" ;;
esac
(
    cd "$work"
    echo "$digest  package.deb" | sha256sum --check --strict
    ar p package.deb data.tar.xz | tar --no-same-owner -xJ --strip-components=4 \
        ./usr/share/qemu-efi-loongarch64/{QEMU_EFI.fd,QEMU_VARS.fd}
)
check_pair "$work"
mkdir "$firmware"
install -m 0444 "$work"/QEMU_{EFI,VARS}.fd "$firmware/"
