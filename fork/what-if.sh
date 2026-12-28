#!/bin/sh
# A live database that is only in memory has grown too large. Four ways to make it smaller are tried on it at once,
# each for real, on a copy of the whole machine; the database that people use sees only the one that worked.
# Runs in a machine made from the image redis:8-alpine, with mfork in it.
orders=${1:-20000}

redis-server --save '' --daemonize yes >/dev/null
until redis-cli ping >/dev/null 2>&1; do sleep 0.05; done
redis-cli config set hash-max-listpack-value 16 >/dev/null
awk -v n="$orders" 'BEGIN { for (i = 1; i <= n; i++)
    printf "HSET order:%d customer c%d address %d-Long-Example-Street-in-Town state %s\n", i, i % 977, i, i % 3 ? "paid" : "open" }' |
    redis-cli --pipe >/dev/null

size() { redis-cli info memory | awk -F: '/^used_memory_dataset:/ { print int($2 / 1024) }'; }
# What every order says, whatever way it is kept in.
orders() {
    redis-cli eval "local all = {} for i = 1, $orders do local o = redis.call('HMGET', 'order:' .. i, 'customer', 'address', 'state')
        all[#all + 1] = redis.sha1hex(tostring(o[1]) .. tostring(o[2]) .. tostring(o[3])) end return redis.sha1hex(table.concat(all))" 0
}
rewrite() { # each order anew, so that it is kept as the settings have it now
    redis-cli eval "for i = 1, $orders do local k = 'order:' .. i local o = redis.call('HGETALL', k) redis.call('DEL', k) redis.call('HSET', k, unpack(o)) end" 0
}
way() {
    case $1 in
    0) redis-cli flushall ;;
    1) redis-cli config set hash-max-listpack-value 64 && rewrite ;;
    2) redis-cli eval "for i = 1, $orders do if redis.call('HGET', 'order:' .. i, 'state') == 'paid' then redis.call('DEL', 'order:' .. i) end end" 0 ;;
    3) redis-cli memory purge ;;
    esac >/dev/null
}
name() {
    case $1 in 0) echo "empty it" ;; 1) echo "pack each order" ;; 2) echo "drop paid orders" ;; 3) echo "ask the allocator" ;; esac
}

before=$(orders)
had=$(size)
echo "$(mfork me) has $orders orders in memory: $had KiB"

# From this line on there are five machines, each with the database running.
set -- $(mfork 4)
if [ "$1" = copy ]; then
    way "$2"
    [ "$(orders)" = "$before" ] && kept=intact || kept=broken
    mfork say "$(size) $kept"
    exit 0
fi
shift
best='' least=$had nth=0
for copy in "$@"; do
    [ "$copy" = - ] && { echo "  a limit left no room to $(name $nth)"; nth=$((nth + 1)); continue; }
    set -- $(mfork wait "$copy")
    echo "  $copy tried to $(name $nth): $2 KiB, the orders are $3"
    if [ "$3" = intact ] && [ "$2" -lt "$least" ]; then best=$nth least=$2; fi
    nth=$((nth + 1))
done
[ "$(orders)" = "$before" ] && [ "$(size)" -ge $((had * 9 / 10)) ] && echo "meanwhile nothing changed here"
way "$best"
[ "$(orders)" = "$before" ] && echo "done here: $(name "$best"), $(size) KiB, the orders are intact"
echo "what-if is done"
sleep infinity
