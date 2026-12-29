#!/bin/bash
# A small change to a busy table waits for a session somebody left open, and everybody else waits behind the change. What
# to end, and what is lost with it? Three copies of the machine each end something else.
# Runs in a machine made from postgres:17, with mfork in it.
now() { date +%s%3N; }
line() { echo "@ $(now) $*"; }
export PGUSER=postgres
sql() { timeout 5 psql -XAtqc "$1" 2>&1; }
up() { until pg_isready -q -h /var/run/postgresql; do sleep 0.1; done; }
export POSTGRES_HOST_AUTH_METHOD=trust
docker-entrypoint.sh postgres >/tmp/server 2>&1 &
until grep -q 'init process complete' /tmp/server; do sleep 0.2; done
sleep 1; up
pgbench -iq -s 5 >/dev/null 2>&1
line "ready"
# What people do on the site: PostgreSQL's own benchmark, 200 orders a second at most.
pgbench -c 8 -R 200 -T 3600 >/dev/null 2>&1 &
done_() { sql 'select xact_commit from pg_stat_database where datname = current_database()'; }
traffic() { # per second over $1 seconds, less what this asks itself
    local a b
    a=$(done_) && sleep "$1" && b=$(done_)
    echo $(((b - a) / $1))
}
watch() { for _ in $(seq "$1"); do line "traffic $(traffic 1)"; done; }
watch 5
# The session left open: an import of 200,000 accounts, not committed yet.
{ echo "begin; insert into pgbench_accounts select 1000000 + n, 1, 0, '' from generate_series(1, 200000) n;"; sleep infinity; } |
    psql -Xq >/dev/null 2>&1 &
sleep 4
line "import open"
watch 3
line "change"
psql -Xqc 'alter table pgbench_accounts add column note text' >/tmp/change 2>&1 &
watch 5
line "waiting $(sql "select count(*) from pg_stat_activity where wait_event_type = 'Lock'")"
state() {
    local import=lost change=undone
    [ "$(sql "select count(*) from pg_stat_activity where state = 'idle in transaction' and query like '%insert into pgbench_accounts%'")" = 1 ] && import=kept
    [ "$(sql "select count(*) from pg_attribute where attrelid = 'pgbench_accounts'::regclass and attname = 'note'")" = 1 ] && change=made
    echo "$(traffic 3) import $import, change $change"
}
way() {
    case $1 in
    0) sql "select pg_cancel_backend(pid) from pg_stat_activity where query like 'alter table%'" ;;
    1) sql "select pg_terminate_backend(pid) from pg_stat_activity where state = 'idle in transaction' and query like '%insert into pgbench_accounts%'" ;;
    2) gosu postgres pg_ctl -D "$PGDATA" -m fast -w restart -l /tmp/server2 ;;
    esac >/dev/null 2>&1
    sleep 1
}
name() { case $1 in 0) echo "stop the change" ;; 1) echo "end the import" ;; 2) echo "restart the database" ;; esac; }
line "fork"
[ -n "${ALONE:-}" ] && set -- copy "$ALONE" || set -- $(mfork 3)
if [ "$1" = copy ]; then
    way "$2"
    after=$(state)
    [ -n "${ALONE:-}" ] && { name "$2"; echo "$after"; exit; }
    mfork say "$after"
    mfork exit 0
fi
shift
line "original $*"
nth=0
for copy in "$@"; do
    line "tried $copy to $(name $nth): $(mfork wait "$copy")"
    nth=$((nth + 1))
done
line "still waiting $(sql "select count(*) from pg_stat_activity where wait_event_type = 'Lock'")"
line "here: stop the change"
way 0
watch 5
line "after $(state)"
echo "lock is done"
sleep infinity
