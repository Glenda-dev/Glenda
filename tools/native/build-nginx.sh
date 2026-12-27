#!/usr/bin/env bash
set -euo pipefail
tools=$(cd "$(dirname "$0")" && pwd)
archive=$(realpath "${1:?nginx release-1.30.9 source archive}")
out=$(realpath "${2:?output directory from build-libc.sh}")
export GLENDA_SYSROOT="$out/sysroot"
echo "094e0ead4fe1ee1b8de0b752179edb991c0d75e93a9b76b31d9f982f2b3c760f  $archive" |sha256sum -c -
cd "$out"
mkdir nginx
tar xzf "$archive" -C nginx --strip-components=1
arch=$(cat "$GLENDA_SYSROOT/arch")
python3 -B "$tools/nginx.py" nginx "$arch"
cd nginx
# Nginx records --with-cc verbatim for -V. Stage the real Glenda driver
# and its target selection together so the build tree stays relocatable.
install -Dm755 "$tools/cc" glenda-tools/cc
install -Dm644 "$tools/target.sh" glenda-tools/target.sh
debug=()
case ${GLENDA_NGINX_DEBUG:-off} in
    on) debug=(--with-debug) ;;
    off) ;;
    *) echo "GLENDA_NGINX_DEBUG must be on or off" >&2; exit 2 ;;
esac
sh auto/configure "${debug[@]}" --crossbuild=Glenda:1:"$arch" --with-cc=./glenda-tools/cc --with-threads \
  --without-http_gzip_module --without-http_rewrite_module --without-pcre \
  --prefix=/usr/local/nginx --with-cc-opt="-Wno-error" >../configure.log 2>&1
make -j4 >../nginx.log 2>&1
