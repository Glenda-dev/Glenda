#!/usr/bin/env bash
# Exercise revision selection with real tar, sha256sum and cache publication.
# No downloads, compiler bootstrap or shared cache are needed.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target
work=$(mktemp -d "$PWD/target/llgo-resolve.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
export work PATH="$work:$PATH"
unset GLENDA_LLGO_REV GLENDA_LLGO_BOOTSTRAP
mkdir -p "$work/tools/llgo"
cp tools/llgo/resolve.sh "$work/tools/llgo/"
cd "$work"
dev=5ef8a76ac996d95aeea8295bf90e290412a5b481
other=1111111111111111111111111111111111111111
reviewed=36993b18d86e4b77221249972831fdeec2773038
for rev in "$dev" "$other" "$reviewed"; do
    mkdir "llgo-$rev"
    tar czf "$rev.tar.gz" "llgo-$rev"
done
# The fixture has its own reviewed archive. Only replace the pinned digest.
digest=$(sha256sum "$reviewed.tar.gz")
sed -i "s/^digest=.*/digest=${digest%% *}/" tools/llgo/resolve.sh
cat >curl <<'SH'
#!/usr/bin/env bash
set -eu
echo "$2" >> "$work/requests"
case $2 in
    https://api.github.com/repos/xgo-dev/llgo/commits/dev) echo '{"sha":"5ef8a76ac996d95aeea8295bf90e290412a5b481"}' ;;
    https://codeload.github.com/xgo-dev/llgo/tar.gz/*) cp "$work/${2##*/}.tar.gz" "$4" ;;
    *) exit 1 ;;
esac
SH
cat >go <<'SH'
#!/usr/bin/env bash
set -eu
[[ $1 == build && $5 == -o ]]
printf '#!/bin/sh\necho "newgen-dev %s"\n' "${PWD##*/}" > "$6"
chmod +x "$6"
SH
chmod +x go curl
resolve=tools/llgo/resolve.sh
host=target/host/llgo
[[ $("$resolve" --online) == "$dev" && $(wc -l < requests) == 2 ]]
[[ $(GLENDA_LLGO_REV=$other "$resolve" --online) == "$other" && $(wc -l < requests) == 3 ]]
[[ $(GLENDA_LLGO_REV=$dev "$resolve" --offline) == "$dev" ]]
[[ $("$resolve" --online --diagnostic) == "$reviewed" && $(wc -l < requests) == 4 ]]
[[ $(GLENDA_LLGO_REV=$other "$resolve" --offline --diagnostic) == "$reviewed" ]]
[[ $("$resolve" --offline) == "$dev" ]]
if GLENDA_LLGO_REV=123 "$resolve" --online 2>/dev/null; then exit 1; fi
if GLENDA_LLGO_REV=$other GLENDA_LLGO_BOOTSTRAP=unused "$resolve" --offline 2>/dev/null; then exit 1; fi
rm "$host/$other.tar.gz.sha256"
if GLENDA_LLGO_REV=$other "$resolve" --offline 2>/dev/null; then exit 1; fi
echo corrupt >> "$host/$reviewed.tar.gz"
(cd "$host" && sha256sum "$reviewed.tar.gz" > "$reviewed.tar.gz.sha256")
if "$resolve" --offline --diagnostic 2>/dev/null; then exit 1; fi
[[ $(cat "$host/revision") == "$dev" && $(wc -l < requests) == 4 ]]
