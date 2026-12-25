#!/bin/sh
set -eu
rm -f /tmp/web.access /tmp/web.error /tmp/r[1-4] /run/web.pid
echo glenda-www >/tmp/proof.txt
nginx -t -c /root/web.conf
nginx -g 'daemon off;' -c /root/web.conf &
master=$!
cleanup() {
    kill -TERM "$master" || true
    sleep 1
    kill -KILL "$master" 2>/dev/null || true
    wait "$master" || true
    cat /tmp/web.error
}
trap cleanup EXIT
sleep 1
cat /tmp/web.error
test "$(cat /run/web.pid)" = "$master"
pids=
for i in 1 2 3 4; do
    busybox wget -T 12 -qO /tmp/r$i http://127.0.0.1:8080/$i &
    pids="$pids $!"
done
ret=0
for pid in $pids; do wait "$pid" || ret=1; done
test "$ret" = 0
for i in 1 2 3 4; do
    cmp /tmp/r$i /tmp/proof.txt
    test "$(grep -c "GET /$i HTTP/1.[01]\" 200 " /tmp/web.access)" = 1
done
trap - EXIT
kill -QUIT "$master"
wait "$master"
cat /tmp/web.error
echo nginx-http-ok
