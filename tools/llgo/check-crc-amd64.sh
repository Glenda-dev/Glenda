#!/usr/bin/env bash
# Linux/amd64 host. Link the production bare-metal helper into an isolated
# copy of the ext4 tests. Use the external linker for Rust .bss relocations.
set -euo pipefail
cd "$(dirname "$0")/../.."
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
[[ $(go env GOHOSTARCH) == amd64 && $(go env GOHOSTOS) == linux ]]
mkdir -p target
tmp=$(mktemp -d "$PWD/target/crc-amd64.XXXXXXXX")
trap 'rm -r -- "$tmp"' EXIT
bash tools/llgo/leaf.sh x86_64 crc32c "$tmp/leaf-x86_64-crc32c.o"
ld.lld -r --gc-sections -u glenda_crc32c -u glenda_crc32c_available \
    "$tmp/leaf-x86_64-crc32c.o" -o "$tmp/rust.syso"
cp services/fs/ext4/guest/*.go "$tmp/"
for f in tools/llgo/testdata/crc-amd64/*.in; do
    name=${f##*/}
    cp "$f" "$tmp/${name%.in}"
done
cd "$tmp"
rm crc_portable.go
go test -ldflags='-linkmode external' -tags glenda_crc32c_snapshots -c -o check .
testargs=(-test.run '^(TestSelectedCRC|TestLeafSnapshot)$' -test.v)
EXPECT_CRC=auto ./check "${testargs[@]}" "$@"
EXPECT_CRC=off timeout 60 qemu-x86_64 -cpu max ./check "${testargs[@]}" "$@"
EXPECT_CRC=off timeout 60 qemu-x86_64 -cpu max,-hypervisor,-sse4.2 ./check "${testargs[@]}"
EXPECT_CRC=on timeout 60 qemu-x86_64 -cpu max,-hypervisor ./check "${testargs[@]}"
