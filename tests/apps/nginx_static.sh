#!/bin/sh
set -eu
rm -f /tmp/static.access /tmp/static.error /tmp/static.bin /run/static.pid
case "${1-static}" in
    static|aio) mode=${1-static} ;;
    *) exit 2 ;;
esac
conf="/root/nginx_${mode}.conf"
nginx -t -c "$conf"
nginx -g 'daemon off;' -c "$conf" &
master=$!
cleanup() {
    kill -TERM "$master" 2>/dev/null || true
    sleep 1
    kill -KILL "$master" 2>/dev/null || true
    wait "$master" || true
    cat /tmp/static.error
}
trap cleanup EXIT
sleep 1
pid=$(cat /run/static.pid)
test "$pid" = "$master"
python3 -Bu /root/nginx_static.py
kill -QUIT "$master"
wait "$master"
trap - EXIT
cat /tmp/static.error
echo "nginx-$mode-ok"
