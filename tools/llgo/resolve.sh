#!/usr/bin/env bash
# Resolve once per workspace build, before starting any target jobs.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target/host/llgo
cd target/host/llgo
# Serialize publication of source archives and the offline default. Readers
# of a pinned revision access immutable, revision-qualified artifacts.
exec 9>resolve.lock
flock 9
export GOWORK=off GOTOOLCHAIN=local
tmp=$(mktemp -d "$PWD/stage.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
if [[ $# -lt 1 || $# -gt 2 || ( $# == 2 && $2 != --diagnostic ) ||
      ( $1 != --online && $1 != --offline ) ]]; then
    echo 'usage: resolve.sh --online|--offline [--diagnostic]' >&2
    exit 2
fi
reviewed=36993b18d86e4b77221249972831fdeec2773038
digest=c9d188d858d0da3d673144287e67a9fb225ee36b66a429f87118722d6abe0a14
if [[ $1 == --offline ]]; then
    export GOPROXY=off GOSUMDB=off
fi
if [[ ${2:-} == --diagnostic ]]; then
    # Closed-world ABI audits are independent of the product compiler.
    rev=$reviewed
elif [[ -v GLENDA_LLGO_REV ]]; then
    rev=$GLENDA_LLGO_REV
elif [[ $1 == --online ]]; then
    rev=$(curl -fsSL https://api.github.com/repos/xgo-dev/llgo/commits/dev |
        python3 -c 'import json,sys; print(json.load(sys.stdin)["sha"])')
elif [[ -z ${GLENDA_LLGO_BOOTSTRAP:-} && -f revision ]]; then
    rev=$(cat revision)
else
    rev=$reviewed
fi
[[ $rev =~ ^[a-f0-9]{40}$ ]] || { echo 'expected a full lowercase LLGo commit hash' >&2; exit 2; }
archive=$rev.tar.gz
if [[ $1 == --offline && -n ${GLENDA_LLGO_BOOTSTRAP:-} ]]; then
    # The guest receives only a pinned stage0 compiler and its provenance.
    [[ $rev == "$reviewed" ]] || { echo "LLGo stage0 requires $reviewed" >&2; exit 1; }
    host=$(rustc -vV | awk '/^host:/ {print $2}')
    python3 - "$GLENDA_LLGO_BOOTSTRAP" "${host%%-*}" "$rev" "$tmp" "$digest" <<'PYTHON'
import hashlib, json, pathlib, sys
work, arch, rev, tmp, source = sys.argv[1:]
manifest = json.loads((pathlib.Path(work)/"manifest.json").read_bytes())
info = manifest["llgo"]
if (manifest["format"] not in ("glenda-selfhost-2", "glenda-selfhost-3") or info["revision"] != rev
        or info["source_sha256"] != source):
    sys.exit("wrong LLGo source revision")
machines = {"aarch64": 183, "riscv64": 243, "x86_64": 62}
if manifest["format"] == "glenda-selfhost-3":
    machines["loongarch64"] = 258
if arch not in machines or set(info["builds"]) != machines.keys():
    sys.exit("wrong LLGo stage0 builder set")
machine = machines[arch]
data = (pathlib.Path(work)/"bootstrap"/arch/"llgo").read_bytes()
if (not data.startswith(b"\x7fELF\x02\x01") or int.from_bytes(data[18:20], "little") != machine
        or hashlib.sha256(data).hexdigest() != info["builds"][arch]["sha256"]):
    sys.exit("wrong LLGo stage0 binary")
out = pathlib.Path(tmp)/"llgo"
out.write_bytes(data)
out.chmod(0o755)
(pathlib.Path(tmp)/"archive.sha256").write_text(f"{source}  {rev}.tar.gz\n")
PYTHON
else
    source=$archive
    if [[ $1 == --online ]]; then
        source=$tmp/source
        curl -fsSL "https://codeload.github.com/xgo-dev/llgo/tar.gz/$rev" -o "$source"
    elif [[ ! -f $archive ]]; then
        echo "missing offline LLGo source $archive" >&2
        exit 1
    fi
    actual=$(sha256sum "$source")
    printf '%s  %s\n' "${actual%% *}" "$archive" > "$tmp/archive.sha256"
    if [[ $rev == "$reviewed" ]]; then
        [[ ${actual%% *} == "$digest" ]] || { echo "wrong LLGo source digest for $rev" >&2; exit 1; }
    elif [[ -f $archive.sha256 ]]; then
        cmp "$tmp/archive.sha256" "$archive.sha256" >&2
    elif [[ $1 == --offline ]]; then
        echo "missing offline LLGo digest for $rev" >&2
        exit 1
    fi
    if [[ $1 == --online ]]; then
        mv "$source" "$archive"
    fi
    tar -xzf "$archive" -C "$tmp"
    (cd "$tmp/llgo-$rev" && go build -buildvcs=false -trimpath -mod=readonly -o "$tmp/llgo" ./cmd/llgo)
fi
version=$("$tmp/llgo" version)
[[ $version == *newgen-dev* ]]
if [[ -f llgo.$rev ]]; then
    cmp "$tmp/llgo" "llgo.$rev"
else
    mv "$tmp/llgo" "llgo.$rev"
fi
mv "$tmp/archive.sha256" "$archive.sha256"
if [[ ${2:-} != --diagnostic ]]; then
    printf '%s\n' "$rev" > "$tmp/revision"
    mv "$tmp/revision" revision
fi
printf '%s\n' "$rev"
