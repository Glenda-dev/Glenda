#!/usr/bin/env bash
# Run from a fresh Git checkout beside the external dependency payload.
# With no arguments build ARM64 and RV64. Pass one to four ISA names
# to choose the media set. No host-built Glenda objects are accepted.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
src=$PWD
work=$(dirname "$src")
bootstrap=$work/bootstrap
four=0
if [[ ${1:-} == --four-targets ]]; then four=1; shift; fi
if (( $# == 0 )); then
    set -- aarch64 riscv64
    if (( four )); then set -- "$@" x86_64 loongarch64; fi
fi
(( $# <= 4 )) || exit 2
declare -A selected=()
targets=()
presets=()
for arch in "$@"; do
    [[ ! -v selected[$arch] ]] || exit 2
    selected[$arch]=1
    presets+=("$arch-linux")
    case "$arch" in
        aarch64) targets+=(aarch64-unknown-none-softfloat aarch64-unknown-uefi) ;;
        riscv64) targets+=(riscv64imac-unknown-none-elf) ;;
        loongarch64) targets+=(loongarch64-unknown-none-softfloat); four=1 ;;
        x86_64) targets+=(x86_64-unknown-none x86_64-unknown-uefi) ;;
        *) echo "unsupported ISA" >&2; exit 2 ;;
    esac
done

export LC_ALL=C GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
commit=$(git rev-parse --verify HEAD)
changes=$(git status --porcelain)
[[ -z "$changes" ]] || { echo "source tree changed" >&2; exit 1; }
verify_args=()
if (( four )) || [[ $(uname -m) == loongarch64 ]]; then verify_args+=(--four-targets); fi
if [[ -n ${GLENDA_INPUT_SHA256:-} ]]; then
    verify_args+=(--sha256 "$GLENDA_INPUT_SHA256")
fi
python3 -B tools/selfhost/verify_inputs.py "$work" "$commit" --source "$src" "${verify_args[@]}"
# Only resume build products created for this checkout by this script.
state=$src/target/selfhost
if [[ -e target || -L target ]]; then
    [[ ! -L target && -f $state/commit && $(cat "$state/commit") == "$commit" ]] ||
        { echo "unexpected target directory" >&2; exit 1; }
else
    mkdir -p "$state"
    printf '%s\n' "$commit" > "$state/commit"
fi
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_HOME=$state/cargo-home CARGO_NET_OFFLINE=true CARGO_INCREMENTAL=0
export RUSTC_BOOTSTRAP=1 GLENDA_LLGO_BOOTSTRAP=$work
export GOROOT=${GOROOT:-/usr/lib/go} GOWORK=off GOPROXY=off GOTOOLCHAIN=local CGO_ENABLED=0
export GOMAXPROCS=1 CARGO_BUILD_JOBS=1 CMAKE_BUILD_PARALLEL_LEVEL=1 GLENDA_BUILD_JOBS=1
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_TARGET_DIR
export RUSTC_WRAPPER="" RUSTC_WORKSPACE_WRAPPER=""
mkdir -p "$CARGO_HOME" "$state/seed"
sed "s|\.\./vendor|$work/vendor|" "$bootstrap/cargo-config.toml" > "$CARGO_HOME/config.toml"
export CARGO_TARGET_AARCH64_UNKNOWN_NONE_SOFTFLOAT_LINKER=ld.lld
export CARGO_TARGET_RISCV64IMAC_UNKNOWN_NONE_ELF_LINKER=ld.lld
export CARGO_TARGET_LOONGARCH64_UNKNOWN_NONE_SOFTFLOAT_LINKER=ld.lld
export CARGO_TARGET_X86_64_UNKNOWN_NONE_LINKER=ld.lld
export CARGO_TARGET_AARCH64_UNKNOWN_UEFI_LINKER=lld-link
export CARGO_TARGET_X86_64_UNKNOWN_UEFI_LINKER=lld-link
GLENDA_RUSTC=$(command -v rustc)
export GLENDA_RUSTC GLENDA_SYSROOT=$state/sysroot
rustc -V
cargo -V
clang --version | head -1
cat > "$state/seed/Cargo.toml" <<'EOF'
[workspace]
[package]
name = "sysroot-seed"
version = "0.0.0"
edition = "2024"
[lib]
path = "lib.rs"
[profile.release]
panic = "abort"
EOF
printf '#![no_std]\nextern crate alloc;\n' > "$state/seed/lib.rs"
for triple in "${targets[@]}"; do
    lib=$GLENDA_SYSROOT/lib/rustlib/$triple/lib
    [[ ! -e "$lib" ]] || continue
    echo "Building Rust standard libraries for $triple"
    # Alpine supplies the exact library workspace and the dependency mirror.
    # Keep this separate from the APK-owned native sysroot, including for UEFI.
    RUSTFLAGS=-Cembed-bitcode=yes cargo -Zbuild-std=core,alloc \
        -Zbuild-std-features=compiler-builtins-mem build --release --offline \
        --manifest-path "$state/seed/Cargo.toml" --target "$triple" --target-dir "$state/stdlib" \
        --message-format=json-render-diagnostics > "$state/$triple.jsonl"
    python3 - "$state/$triple.jsonl" "$lib" <<'PY'
import json, pathlib, shutil, sys, tempfile
dest = pathlib.Path(sys.argv[2])
dest.parent.mkdir(parents=True, exist_ok=True)
names = {"core", "alloc", "compiler_builtins"}
found = set()
with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
    for line in open(sys.argv[1]):
        event = json.loads(line)
        if event["reason"] != "compiler-artifact" or event["target"]["name"] not in names:
            continue
        name = event["target"]["name"]
        archive, = [f for f in event["filenames"] if f.endswith(".rlib")]
        if name in found:
            sys.exit("ambiguous standard library")
        found.add(name)
        shutil.copyfile(archive, pathlib.Path(tmp)/pathlib.Path(archive).name)
    if found != names:
        sys.exit("incomplete bare-metal sysroot")
    pathlib.Path(tmp).rename(dest)
PY
    # Only the three private rlibs are needed by subsequent target jobs.
    cargo clean --offline --manifest-path "$state/seed/Cargo.toml" --target-dir "$state/stdlib"
done

# Route target compilations and --print target-libdir to the private rlibs.
# Leave native procedural macros, build scripts and the host CLI on Alpine.
mkdir -p "$state/bin"
cat > "$state/bin/rustc" <<'EOF'
#!/bin/sh
for arg do
    case "${arg#--target=}" in
        aarch64-unknown-none-softfloat|riscv64imac-unknown-none-elf|loongarch64-unknown-none-softfloat|x86_64-unknown-none|aarch64-unknown-uefi|x86_64-unknown-uefi)
            exec "$GLENDA_RUSTC" --sysroot "$GLENDA_SYSROOT" "$@" ;;
    esac
done
exec "$GLENDA_RUSTC" "$@"
EOF
chmod 700 "$state/bin/rustc"
export PATH="$state/bin:$PATH" RUSTC="$state/bin/rustc"
if [[ -v selected[riscv64] ]]; then
    edk=$state/edk2
    if [[ ! -d $edk ]]; then cp -R "$bootstrap/edk2" "$edk"; fi
    tools=$edk/BaseTools/Source/C
    mkdir -p "$tools/bin" "$tools/libs"
    make -s -C "$tools/Common" -j1
    make -s -C "$tools/GenFw" -j1
    export GLENDA_GENFW="$tools/bin/GenFw"
    "$GLENDA_GENFW" --version
fi

cargo build --frozen --package glenda-build --bin glenda --target-dir "$state/cli"
glenda=$state/cli/debug/glenda
if (( $# == 1 )); then
    "$glenda" --offline --config "${presets[0]}" image
    image="target/image/glenda-$1-alpine/release/$1/glenda.img"
else
    "$glenda" --offline media "${presets[@]}"
    image=target/image/glenda-alpine/release/universal/glenda.img
fi
test -s "$image"
test -s target/host/keys/module.seed
sha256sum "$image"
