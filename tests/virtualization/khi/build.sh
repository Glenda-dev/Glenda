#!/usr/bin/env bash
# Build either the interoperability fixture or the Mach port via tools/xnu.
set -euo pipefail
out=$(realpath -m "${1:?usage: build.sh OUT}")
shift
mkdir -p "$out"
cd "$(dirname "$0")/../../.."
flags=(--target=aarch64-none-elf -ffreestanding -fno-stack-protector -mgeneral-regs-only -ffixed-x18
       -fno-unwind-tables -fpie -fvisibility=hidden -Os -Wall -Wextra -Werror -Iruntime/khi)
case ${KHI_IDLE_TEST:-0} in
    0) ;;
    1) [[ ${KHI_MACH:-0} == 1 ]] || { echo 'KHI_IDLE_TEST requires Mach clock' >&2; exit 1; }
       flags+=(-DKHI_IDLE_TEST) ;;
    *) echo 'KHI_IDLE_TEST must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_LATE:-0} in
    0) ;;
    1) [[ ${KHI_REBIND:-0} == 1 ]] || { echo 'KHI_LATE requires KHI_REBIND=1' >&2; exit 1; }
       flags+=(-DKHI_LATE) ;;
    *) echo 'KHI_LATE must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_REBIND:-0} in
    0) ;;
    1) [[ ${KHI_MACH:-0} == 1 ]] || { echo 'KHI_REBIND requires Mach block workload' >&2; exit 1; }
       flags+=(-DKHI_REBIND) ;;
    *) echo 'KHI_REBIND must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_REMAP:-0} in
    0) ;;
    1) [[ ${KHI_MACH:-0} == 1 ]] || { echo 'KHI_REMAP requires Mach tasks' >&2; exit 1; }
       flags+=(-DKHI_REMAP) ;;
    *) echo 'KHI_REMAP must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_PREEMPT:-0} in
    0) ;;
    1) [[ ${KHI_PRODUCERS:-0} == 1 ]] || { echo 'KHI_PREEMPT requires KHI_PRODUCERS=1' >&2; exit 1; }
       flags+=(-DKHI_PREEMPT) ;;
    *) echo 'KHI_PREEMPT must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_PRODUCERS:-0} in
    0) ;;
    1) flags+=(-DKHI_PRODUCERS) ;;
    *) echo 'KHI_PRODUCERS must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_DISORDER:-0} in
    0) ;;
    1) [[ ${KHI_CHANNELS:-0} == 1 ]] || { echo 'KHI_DISORDER requires KHI_CHANNELS=1' >&2; exit 1; }
       flags+=(-DKHI_DISORDER) ;;
    *) echo 'KHI_DISORDER must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_CHANNELS:-0} in
    0) ;;
    1) flags+=(-DKHI_CHANNELS -fno-strict-aliasing) ;;
    *) echo 'KHI_CHANNELS must be 0 or 1' >&2; exit 1 ;;
esac
case ${KHI_WRAP:-0} in
    0) ;;
    1) flags+=(-DKHI_WRAP) ;;
    *) echo 'KHI_WRAP must be 0 or 1' >&2; exit 1 ;;
esac
if [[ ${KHI_MACH:-0} == 1 ]]; then
    [[ $# == 2 ]]
    flags+=(-DKHI_MACH)
else
    [[ $# == 0 ]]
fi
clang "${flags[@]}" -c runtime/khi/khi.c -o "$out/khi.o"
clang "${flags[@]}" -c runtime/khi/aarch64.S -o "$out/start.o"
probe=()
if [[ ${KHI_PREEMPT:-0} == 1 ]]; then
    [[ ${KHI_MACH:-0} == 1 ]] || { echo 'KHI_PREEMPT requires Mach tasks' >&2; exit 1; }
    clang "${flags[@]}" -c tests/virtualization/khi/preempt.S -o "$out/preempt.o"
    probe=("$out/preempt.o")
fi
case ${KHI_SIMD:-0} in
    0) ;;
    1) [[ ${KHI_MACH:-0} == 1 ]] || { echo 'KHI_SIMD requires Mach tasks' >&2; exit 1; }
       flags+=(-DKHI_SIMD)
       clang "${flags[@]}" -c runtime/xnu/simd.S -o "$out/simd.o"
       probe+=("$out/simd.o") ;;
    *) echo 'KHI_SIMD must be 0 or 1' >&2; exit 1 ;;
esac
tracking=()
case ${KHI_COMMON_RX:-0} in
    0) span=0 ;;
    1) span=131072; flags+=(-DKHI_COMMON_RX); tracking+=(--wrap=khi_reap) ;;
    *) echo 'KHI_COMMON_RX must be 0 or 1' >&2; exit 1 ;;
esac
for mode in xnu hosted; do
    arch=("$out/start.o")
    base=0x40000000
    entry=_start
    if [[ $mode == hosted ]]; then
        arch=()
        flags+=(-DKHI_HOSTED)
        base=${HOSTED_BASE:-0xfffffffec0000000}
        entry=hosted_entry
    fi
    clang "${flags[@]}" -c tests/virtualization/khi/adapter.c -o "$out/$mode.o"
    ld.lld -static "${tracking[@]}" --no-undefined --build-id=none -T tests/virtualization/khi/image.ld \
        "--defsym=image_base=$base" "--defsym=shared_rx=$span" --entry="$entry" -o "$out/$mode.elf" \
        "${arch[@]}" "${probe[@]}" "$out/$mode.o" "$out/khi.o" "$@"
    llvm-objcopy -O binary "$out/$mode.elf" "$out/$mode.bin"
    python3 tests/virtualization/khi/pack.py "$out/$mode" "$#"
done
