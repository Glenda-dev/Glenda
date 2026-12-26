#!/usr/bin/env bash
# Check argv construction without invoking the compiler or a foreign binary.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cat > "$work/uname" <<'QUERY'
#!/usr/bin/env bash
[[ $1 == -m ]] || exit 1
echo "$BUILDER"
QUERY
cat > "$work/llgo" <<'COMPILER'
#!/usr/bin/env bash
printf '%s\n' "$@"
COMPILER
chmod +x "$work/llgo" "$work/uname"
for arch in loongarch64 x86_64 aarch64 riscv64; do
    expected=(ir)
    if [[ $arch == loongarch64 ]]; then
        expected+=(-target tools/llgo/loong64-host.json)
        [[ -s tools/llgo/loong64-host.json ]]
    fi
    args=(-triple riscv64-unknown-none-elf -o "dir with spaces/service.ll" ./services/executive/execution)
    printf '%s\n' "${expected[@]}" "${args[@]}" >"$work/want"
    PATH="$work:$PATH" BUILDER=$arch tools/llgo/ir.sh "$work/llgo" "${args[@]}" >"$work/got"
    cmp "$work/want" "$work/got"
done
