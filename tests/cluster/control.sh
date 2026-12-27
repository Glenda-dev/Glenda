#!/usr/bin/env bash
# Run one four-ISA control workload. Keep private inputs out of Git.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."

usage() {
    echo "usage: $0 {cuts|pairs|handles|partition|review} NEW_OUTPUT [--allow-isolated-rc RXE_DIR]" >&2
    echo "       $0 {shared|private|scale|admission} NEW_OUTPUT {--fabric|--allow-isolated-rc} RXE_DIR" >&2
    exit 2
}
movement=0
case ${1-} in
    cuts|pairs|handles|partition|review) work=$1 ;;
    shared|private|scale|admission) work=$1; movement=1 ;;
    *) usage ;;
esac
rxe=
if [[ $# == 4 && ( $3 == --allow-isolated-rc || ( $3 == --fabric && $movement == 1 && $work != admission ) ) ]]; then
    rxe=$(realpath -e "$4")
    test -s "$rxe/linux/arch/x86/boot/bzImage" && test -s "$rxe/initrd" || usage
elif [[ $# != 2 || $movement == 1 ]]; then
    usage
fi
clean_inputs() {
    git diff --exit-code HEAD --quiet &&
        [[ -z $(git ls-files --others --exclude-standard -- '*.go' '*.rs' '*.c' '*.h' '*.hpp' '*.cpp' '*.S' '*.py' '*.sh' '*.toml' '*.ld') ]]
}
clean_inputs || { echo "Use a clean source tree with no untracked build inputs" >&2; exit 1; }
export GLENDA_REVISION
GLENDA_REVISION=$(git rev-parse HEAD)
mkdir -m 700 "$2"
out=$(realpath "$2")
arches=(x86_64 aarch64 riscv64 loongarch64)
cargo build --offline -p glenda-build
target=$(cargo metadata --offline --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
cp "$target/debug/glenda" "$out/glenda"
for arch in "${arches[@]}"; do
    python3 -B tools/gonative/build.py "$arch" ./tests/cluster/guest "$out/root/$arch/init"
done
if ((movement)); then
    python3 -B tests/cluster/movement_matrix.py "$work" "$out" "$3" "$rxe"
    test "$(git rev-parse HEAD)" = "$GLENDA_REVISION"
    clean_inputs
    mv "$out/summary.tmp" "$out/summary.json"
    echo "Verified $work in $out/summary.json"
    exit
fi
common=(--glenda "$out/glenda" --root "$out/root" --workload "$work" --timeout 350)
checks=()
if [[ $work == cuts ]]; then
    checks+=(--budget --flow)
else
    common+=(--cold-only)
fi
trials=()
for arch in "${arches[@]}"; do
    trials+=("$out/tls-$arch")
    python3 -B tests/cluster/run.py "$arch" "${common[@]}" --report "$out/tls-$arch"
    if [[ -n ${rxe-} ]]; then
        trials+=("$out/rc-$arch")
        python3 -B tests/cluster/run.py "$arch" "${common[@]}" --report "$out/rc-$arch" \
            --profile 1 --allow-isolated-rc --rxe "$rxe"
    fi
done
if [[ -n ${rxe-} ]]; then
    checks+=(--matrix "$work")
fi
test "$(git rev-parse HEAD)" = "$GLENDA_REVISION"
clean_inputs
python3 -B tests/cluster/control_report.py "${checks[@]}" "${trials[@]}" > "$out/summary.tmp"
mv "$out/summary.tmp" "$out/summary.json"
echo "Verified ${#trials[@]} trials in $out/summary.json"
