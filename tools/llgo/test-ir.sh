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

# Cross-package standard-library use (e.g. math/bits) makes LLGo append
# a second IR module. A valid link imports the referenced function only.
file="$work/two packages.ll"
cat > "$file" <<'IR'
; === Package: app ===
source_filename = "app"
target datalayout = "e-i64:64-n32:64-S128"
target triple = "riscv64-unknown-none-elf"
declare i64 @answer()
define i64 @get() {
  %r = call i64 @answer()
  ret i64 %r
}
IR
cp "$file" "$work/first"
tools/llgo/link-ir.sh "$file"
cmp "$file" "$work/first"
cat >> "$file" <<'IR'
; === Package: helper ===
source_filename = "helper"
target datalayout = "e-i64:64-n32:64-S128"
target triple = "riscv64-unknown-none-elf"
define i64 @answer() { ret i64 42 }
define i64 @unused() { ret i64 7 }
IR
for changed in 's/riscv64/aarch64/' 's/i64:64/i64:32/'; do
    sed "/Package: helper/,$ $changed" "$file" > "$work/mismatch"
    if tools/llgo/link-ir.sh "$work/mismatch"; then exit 1; fi
done
tools/llgo/link-ir.sh "$file"
grep -q '^define i64 @answer()' "$file"
if grep -q '@unused' "$file"; then exit 1; fi
