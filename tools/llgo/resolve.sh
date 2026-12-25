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
case ${1:-} in
    --online)
        rev=$(curl -fsSL https://api.github.com/repos/xgo-dev/llgo/commits/dev |
            python3 -c 'import json,sys; print(json.load(sys.stdin)["sha"])')
        ;;
    --offline)
        export GOPROXY=off GOSUMDB=off
        # Also support the initial, explicitly provisioned source archive.
        rev=36993b18d86e4b77221249972831fdeec2773038
        if [[ -f revision ]]; then rev=$(cat revision); fi
        ;;
    *) echo 'usage: resolve.sh --online|--offline' >&2; exit 2 ;;
esac
[[ $rev =~ ^[a-f0-9]{40}$ ]]
archive=$rev.tar.gz
if [[ $1 == --online ]]; then
    curl -fsSL "https://codeload.github.com/xgo-dev/llgo/tar.gz/$rev" -o "$tmp/source"
    if [[ -f $archive.sha256 ]]; then
        cmp "$tmp/source" "$archive"
    else
        mv "$tmp/source" "$archive"
    fi
fi
if [[ -f $archive.sha256 ]]; then
    sha256sum --status -c "$archive.sha256"
elif [[ $1 == --offline ]]; then
    echo "c9d188d858d0da3d673144287e67a9fb225ee36b66a429f87118722d6abe0a14  $archive" | sha256sum --status -c -
fi
tar -xzf "$archive" -C "$tmp"
(cd "$tmp/llgo-$rev" && go build -buildvcs=false -trimpath -mod=readonly -o "$tmp/llgo" ./cmd/llgo)
"$tmp/llgo" version | grep -q 'newgen-dev'
sha256sum "$archive" > "$tmp/archive.sha256"
mv "$tmp/archive.sha256" "$archive.sha256"
if [[ -f llgo.$rev ]]; then
    cmp "$tmp/llgo" "llgo.$rev"
else
    mv "$tmp/llgo" "llgo.$rev"
fi
printf '%s\n' "$rev" > "$tmp/revision"
mv "$tmp/revision" revision
printf '%s\n' "$rev"
