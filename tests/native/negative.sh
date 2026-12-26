#!/usr/bin/env bash
# Each case has an independent signed root. No test-only guest entry or
# application-level error injection is needed.
set -euo pipefail
base=$(realpath "${1:?directory of fat-<isa> SDK builds}")
out=${2:?new output directory}
mkdir "$out"
make_root=$(cd "$(dirname "$0")/../../tools/native" && pwd)/make-root.sh
restricted_root() {
    local name=$1 rule=$2
    shift 2
    "$make_root" "$base" "$out/$name" "$@"
    printf '%s\n' "$rule" >"$out/$name/etc/glenda/grants"
}
restricted_root no-threads 'deny rt.threads' threads
restricted_root no-ports 'deny rt.ports' threads
restricted_root no-clock 'clock-domain 2' threads
restricted_root no-eventfd 'deny eventfd' threads
restricted_root no-files 'deny unix.files' nginx -t
"$make_root" "$base" "$out/no-listen" nginx -t
rm "$out/no-listen/etc/glenda/listeners"
"$make_root" "$base" "$out/wrong-port" nginx -t
printf '0.0.0.0:8081\n' >"$out/wrong-port/etc/glenda/listeners"
# Repeat the capability and capacity failures on the real server. Eventfd
# and detached worker creation are exercised after configuration parsing.
restricted_root no-nginx-threads 'deny rt.threads' nginx
restricted_root no-nginx-clock 'clock-domain 2' nginx
restricted_root no-nginx-eventfd 'deny eventfd' nginx
restricted_root no-nginx-quota 'thread-limit 2' nginx
"$make_root" "$base" "$out/no-nginx-library" nginx -t
sed -i '1i load_module /lib/ngx_missing_module.so;' "$out/no-nginx-library/usr/local/nginx/conf/nginx.conf"
