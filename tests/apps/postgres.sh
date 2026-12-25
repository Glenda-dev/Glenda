#!/bin/sh
set -eu
umask 077
export PATH=/usr/libexec/postgresql18:$PATH
export LC_ALL=C
export PGDATA=/var/lib/postgresql/test
export PGHOST=/var/lib/postgresql
export PGDATABASE=postgres
cd "$PGHOST"
test "$(id -u)" != 0
test "$(id -un)" = postgres
id
postgres --version
psql --version
host=''
socket=$PGHOST
auth=reject
if [ "${2:-local}" = tcp ]; then
    host=127.0.0.1
    socket=''
    export PGUSER=postgres PGHOST=$host PGPORT=5432 PGPASSFILE="$PWD/.pgpass"
    if [ "$1" = install ]; then
        head -c 36 /dev/urandom | base64 >new-password
        test "$(wc -c <new-password)" -eq 49
        { printf '127.0.0.1:5432:postgres:postgres:'; cat new-password; } >"$PGPASSFILE"
        auth=scram-sha-256
    fi
fi
if [ "$1" = install ]; then
    pw=''
    if [ "$auth" = scram-sha-256 ]; then pw="--pwfile=$PWD/new-password"; fi
    initdb -D "$PGDATA" --locale=C --encoding=UTF8 --auth-local=peer --auth-host="$auth" $pw \
        --set=max_connections=8 --set=shared_buffers=1MB --set=huge_pages=off \
        --set=dynamic_shared_memory_type=mmap --set=io_method=sync --set=max_worker_processes=1
    if [ -n "$pw" ]; then rm -f new-password; fi
fi
postgres -D "$PGDATA" -h "$host" -k "$socket" >server.log 2>&1 &
pid=$!
cleanup() {
    touch release
    cat server.log
    kill -INT "$pid" 2>/dev/null || true
    wait "$pid" || true
}
trap cleanup EXIT
for i in $(seq 1 40); do
    kill -0 "$pid" || exit 1
    if pg_isready -q -t 1; then break; fi
    sleep 1
done
sql() { psql -w -X -qAt -v ON_ERROR_STOP=1 -c "$1"; }
test "$(sql 'SELECT current_user')" = postgres
if [ -n "$host" ]; then
    if PGPASSFILE=/dev/null psql -w -X -qAt -c 'SELECT 1' >/dev/null 2>&1; then exit 1; fi
    test "$(sql "SELECT inet_server_addr()='127.0.0.1' AND inet_client_addr()='127.0.0.1'")" = t
    echo postgres-scram-ok
else
    test "$(sql "SELECT inet_server_addr() IS NULL AND inet_client_addr() IS NULL")" = t
    echo postgres-peer-ok
fi
if [ "$1" = install ]; then
    sql 'CREATE TABLE tally (id integer PRIMARY KEY, n int NOT NULL); INSERT INTO tally VALUES (1,0)'
    sql 'BEGIN; UPDATE tally SET n=999; ROLLBACK'
    test "$(sql 'SELECT n FROM tally')" = 0
    # Hold a row lock until a third session sees the second waiting.
    rm -f holding release
    psql -w -X -qAt -v ON_ERROR_STOP=1 <<'SQL' &
BEGIN;
UPDATE tally SET n=n+1;
\! touch holding; for i in $(seq 1 60); do test -f release && break; sleep 1; done
COMMIT;
SQL
    first=$!
    for i in $(seq 1 20); do
        if [ -f holding ]; then break; fi
        kill -0 "$first" || exit 1
        sleep 1
    done
    test -f holding
    PGAPPNAME=waiter psql -w -X -qAt -v ON_ERROR_STOP=1 -c 'BEGIN; UPDATE tally SET n=n+2; COMMIT' &
    second=$!
    observed=0
    for i in $(seq 1 15); do
        observed=$(sql "SELECT count(*) FROM pg_stat_activity WHERE application_name='waiter' AND wait_event_type='Lock'")
        if [ "$observed" = 1 ]; then break; fi
        sleep 1
    done
    touch release
    test "$observed" = 1
    wait "$first"
    wait "$second"
    echo postgres-concurrency-rollback-ok
fi
test "$(sql 'SELECT n FROM tally WHERE id=1')" = 3
echo postgres-tally-3
sql 'CHECKPOINT'
kill -INT "$pid"
wait "$pid"
trap - EXIT
if [ "$1" = reboot ] && [ -n "$host" ]; then rm -f "$PGPASSFILE"; fi
cat server.log
echo "postgres-$1-ok"
