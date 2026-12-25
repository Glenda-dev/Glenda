#!/usr/bin/env bash
# --offline restricts dependency resolution, --live separately selects
# the mandatory N2 public network gate. AMD64 is additive to the original pair.
set -euo pipefail
cd "$(dirname "$0")/../.."
args=()
arches=(riscv64 aarch64)
for option in "$@"; do
    case "$option" in
        --offline)
            args+=(--offline)
            export CARGO_NET_OFFLINE=true GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local
            ;;
        --amd64) arches=(riscv64 aarch64 x86_64) ;;
        *) echo "usage: $0 [--offline] [--amd64]" >&2; exit 2 ;;
    esac
done
export GLENDA_TEST_ARCHES="${arches[*]}"
mkdir -p target/reports/alpine
python3 -B tests/alpine/test_volumes.py
python3 -B tests/alpine/test_evidence.py
python3 -B tests/alpine/test_supplement.py
python3 -B tests/bench/test_compare.py
python3 -B tests/bench/test_report.py

# Keep both summaries beside their original evidence and bind this invocation
# to its own directory even when other test runs finish at the same time.
batch=$(mktemp -d "$PWD/target/reports/alpine/$(date -u +%Y%m%dT%H%M%SZ)-XXXXXXXX")
GLENDA_ALPINE_OUTPUT="$batch/main" cargo xtask "${args[@]}" media "${arches[@]/%/-alpine}" --test --alpine --live
public="$batch/main-public.json"
anchor=$(sha256sum "$public" | cut -d' ' -f1)

# The live run has now provisioned the root volumes and the musl sysroots.
# Keep supplemental tests separate from the sealed main evidence tree.
python3 -B tests/guestbase/test_prepare.py
supplement="$batch/supplement"
mkdir -m 700 "$supplement"
echo "Supplemental boot evidence $supplement"
for suite in context translation vector; do
    python3 -B "tests/$suite/guest.py" --output "$supplement/$suite" "${arches[@]}"
done
python3 -B tests/boot/bindings.py --output "$supplement/bindings"
python3 -B tests/boot/abort.py --output "$supplement/abort"
python3 -B tests/alpine/mounted.py --output "$supplement/mounted"
PYTHONPATH=tests/alpine python3 -B - "$batch/main/acceptance.json" <<'PY'
from pathlib import Path
import sys
from accept import read, revision

if revision() != read(Path(sys.argv[1]))["revision"]:
    raise SystemExit("source changed during supplemental boots")
PY
python3 -B tests/alpine/supplement.py "$supplement" "$public" --sha256 "$anchor" \
    --output "$batch/supplement-public.json"
echo "Audited $((21 * ${#arches[@]})) main and $((10 * ${#arches[@]})) supplemental boots in $batch"
