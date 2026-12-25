#!/bin/sh
set -eu
cli() { valkey-cli --raw -h 127.0.0.1 -p 6379 "$@"; }
check() {
    want=$1; shift
    got=$(cli "$@")
    if [ "$got" != "$want" ]; then echo "mismatch $1 ($got vs $want)"; return 1; fi
}
mkdir -p /root/kv
valkey-server --bind 127.0.0.1 --port 6379 --maxclients 32 --protected-mode yes --daemonize no \
    --dir /root/kv --dbfilename dump.rdb --logfile '' --save '' > /tmp/valkey.log 2>&1 &
pid=$!
cleanup() {
    cat /tmp/valkey.log
    kill "$pid" 2>/dev/null || true
    wait "$pid" || true
}
trap cleanup EXIT
for i in 1 2 3 4 5 6 7 8; do
    kill -0 "$pid" || exit 1
    if [ "$(cli ping 2>/dev/null || true)" = PONG ]; then break; fi
    sleep 1
done
check PONG ping
echo tcp-pong
if [ "$1" = install ]; then
    check OK set proof glenda
    check glenda get proof
    printf 'MULTI\nSET account 40\nINCRBY account 2\nGET account\nEXEC\n' | cli >/tmp/txn
    cat /tmp/txn
    printf 'OK\nQUEUED\nQUEUED\nQUEUED\nOK\n42\n42\n' | cmp - /tmp/txn
    pids=
    for n in 1 2 3 4; do
        cli -r 8 incr tally >"/tmp/w$n" &
        pids="$pids $!"
    done
    for p in $pids; do wait "$p"; done
    cat /tmp/w[1-4] | sort -n | cmp - /root/expected
    check 32 get tally
    check OK set expiring short EX 2
    check short get expiring
    sleep 3
    check 0 exists expiring
    check -2 ttl expiring
    echo transaction-concurrency-expiry-ok
    valkey-benchmark -h 127.0.0.1 -p 6379 -c 4 -n 100 -t set,get --csv
fi
check glenda get proof
check 42 get account
check 32 get tally
check 0 exists expiring
check OK save
test -s /root/kv/dump.rdb
cli shutdown save
wait "$pid"
trap - EXIT
cat /tmp/valkey.log
echo "valkey-$1-ok"
