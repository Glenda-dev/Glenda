# Replaces the one-shot smoke benchmark inside valkey.sh's install branch.
# Snapshot the same server before warmup and after each SET/GET pair.
stats() {
    cli info commandstats > /tmp/kv.stats
    grep -E '^cmdstat_(set|get):' /tmp/kv.stats
}
echo kv-start
stats
for requests in 100 400 400 400; do
    echo "kv-round $requests"
    cli time > /tmp/kv.begin
    valkey-benchmark -h 127.0.0.1 -p 6379 -c 4 -n "$requests" -t set,get --csv > /tmp/kv.csv
    cli time > /tmp/kv.end
    cat /tmp/kv.begin /tmp/kv.csv /tmp/kv.end
    stats
done
echo kv-end
