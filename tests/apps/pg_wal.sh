#!/bin/sh
# All database commands, including the server and pgbench, run as postgres.
set -eu
umask 077
export PATH=/usr/libexec/postgresql18:$PATH LC_ALL=C
export PGHOST=/var/lib/postgresql PGUSER=postgres PGDATABASE=postgres
export PGDATA=$PGHOST/waltest
cd "$PGHOST"
test "$(id -u)" -gt 0 && test "$(id -un)" = postgres
id
pgbench --version
postgres --version
sql() { psql -w -X -Atq -v ON_ERROR_STOP=1 -c "$1"; }
case "$1" in
    prepare)
        initdb -D "$PGDATA" --locale=C --encoding=UTF8 --auth-local=peer --auth-host=reject \
            --set=max_connections=8 --set=shared_buffers=1MB --set=huge_pages=off \
            --set=dynamic_shared_memory_type=mmap --set=io_method=sync --set=max_worker_processes=1 \
            --set=fsync=on --set=synchronous_commit=on --set=full_page_writes=on
        ;;
    exercise)
        pg_controldata | grep '^Database cluster state: *shut down$'
        ;;
    recover)
        test -s "$PGDATA/postmaster.pid"
        pg_controldata | grep '^Database cluster state: *in production$'
        pg_waldump -p "$PGDATA/pg_wal" -s "$2" -n 1 -x "$3" -r Heap >open.wal
        pg_waldump -p "$PGDATA/pg_wal" -s "$2" -n 1 -x "$4" -r Transaction >committed.wal
        grep 'desc: INSERT' open.wal
        grep 'desc: COMMIT' committed.wal
        ;;
    *) exit 2 ;;
esac
postgres -D "$PGDATA" -h '' -k "$PGHOST" >server.log 2>&1 &
server=$!
cleanup() {
    cat server.log
    kill -INT "$server" 2>/dev/null || true
    wait "$server" || true
}
trap cleanup EXIT
for i in $(seq 1 60); do
    kill -0 "$server" || exit 1
    if pg_isready -q -t 4; then break; fi
    sleep 1
done
test "$(sql "SELECT current_user='postgres' AND inet_server_addr() IS NULL AND NOT pg_is_in_recovery()")" = t
test "$(sql "SELECT current_setting('fsync'),current_setting('synchronous_commit'),current_setting('full_page_writes')")" = 'on|on|on'
echo "PG_SYNC fsync=on synchronous_commit=on full_page_writes=on wal_sync_method=$(sql 'SHOW wal_sync_method')"
verify_load() {
    result=$(sql 'SELECT (SELECT count(*) FROM pgbench_history), (SELECT sum(delta) FROM pgbench_history),
        (SELECT sum(abalance) FROM pgbench_accounts), (SELECT sum(tbalance) FROM pgbench_tellers),
        (SELECT sum(bbalance) FROM pgbench_branches)')
    echo "PG_BALANCE=$result"
    test "$(sql 'SELECT count(*) FROM pgbench_accounts')" = 100000
    echo "$result" | awk -F'|' 'NF==5 && $1==50 && $2==$3 && $3==$4 && $4==$5 {ok=1} END{exit !ok}'
}
case "$1" in
    prepare)
        sql 'CREATE TABLE cutstate(id integer PRIMARY KEY, note text NOT NULL)'
        pgbench -i -s 1 -I dtgp
        test "$(sql 'SELECT count(*) FROM pgbench_accounts')" = 100000
        ;;
    exercise)
        echo PG_BENCH_BEGIN
        pgbench --random-seed=9173 -n -M prepared -j 1 -c 2 -t 25 -l --log-prefix=timings
        echo PG_BENCH_END
        awk 'NF>=5 && $3 ~ /^[0-9]+$/ {print "PG_SAMPLE",$1,$2,$3}' timings.*
        verify_load
        sql 'CHECKPOINT'
        echo "PG_START=$(sql 'SELECT pg_current_wal_insert_lsn()')"
        PGAPPNAME=held psql -w -X -qAt -v ON_ERROR_STOP=1 >held.log 2>&1 <<'SQL' &
BEGIN;
INSERT INTO cutstate VALUES(2,'in flight');
SELECT pg_sleep(600);
SQL
        held=$!
        for i in $(seq 1 40); do
            kill -0 "$held" || exit 1
            xid=$(sql "SELECT backend_xid FROM pg_stat_activity WHERE application_name='held' AND state='active' AND wait_event='PgSleep'")
            if [ -n "$xid" ]; then break; fi
            sleep 1
        done
        test -n "$xid"
        echo "PG_OPEN=$xid"
        # The client emits this marker only after it has received COMMIT.
        # No CHECKPOINT, sync, disconnect of the held transaction or shutdown.
        psql -w -X -At -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
INSERT INTO cutstate VALUES(1,'acknowledged');
SELECT 'PG_COMMITTED=' || pg_current_xact_id();
COMMIT;
\echo PG_COMMIT_OK
SQL
        wait "$held"
        exit 1
        ;;
    recover)
        grep 'database system was interrupted' server.log
        grep 'automatic recovery in progress' server.log
        grep 'redo starts at' server.log
        grep 'redo done at' server.log
        test "$(sql 'SELECT id,note FROM cutstate ORDER BY id')" = '1|acknowledged'
        sql "SELECT pg_xact_status('$3'::xid8),pg_xact_status('$4'::xid8)" | grep -Fx 'aborted|committed'
        verify_load
        echo PG_RECOVERY_OK
        ;;
esac
sql 'CHECKPOINT'
kill -INT "$server"
wait "$server"
trap - EXIT
grep 'database system is shut down' server.log
pg_controldata | grep '^Database cluster state: *shut down$'
echo "PG_DONE_$1"
