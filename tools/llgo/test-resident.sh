#!/usr/bin/env bash
# Link allocation-free residents against the selected compiler without a VM.
set -euo pipefail
cd "$(dirname "$0")/../.."
rev=${GLENDA_LLGO_REV-$(cat target/host/llgo/revision)}
[[ $rev =~ ^[a-f0-9]{40}$ ]]
export GLENDA_LLGO_REV="$rev" GOPROXY=off GOSUMDB=off GOWORK=off GOTOOLCHAIN=local
go test -tags glendaguest ./services/persona/linux/guest
go test ./services/storage/storage/guest ./services/fs/ext4/guest
read -ra arches <<< "${GLENDA_TEST_ARCHES:-aarch64 riscv64 x86_64}"
for arch in "${arches[@]}"; do
    for module in persona/linux storage/storage fs/ext4; do
        dir=target/llgo-test/$arch/$rev
        tools/llgo/build.sh "$arch" "$dir/${module##*/}.elf" "services/$module/guest"
    done
    echo "$arch LLGo $rev resident links passed"
done
