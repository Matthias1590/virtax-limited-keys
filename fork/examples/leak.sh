#!/bin/bash
# A web server that grows until it is killed. To see what fills it, Node.js writes down its whole memory, and answers
# nobody while it does. Here a copy of the machine does that, and the site goes on.
# Runs in a machine made from node:22-slim, with mfork and this directory in /example, and express in it.
cd /example
now() { date +%s%3N; }
line() { echo "@ $(now) $*"; }
node --heapsnapshot-signal=SIGUSR2 --max-old-space-size=900 leak-server.js &
server=$!
until curl -s localhost:3000 >/dev/null 2>&1 || node -e 'require("http").get({port:3000},()=>process.exit(0)).on("error",()=>process.exit(1))'; do sleep 0.1; done
rss() { awk '/VmRSS/ { print int($2 / 1024) }' /proc/$server/status; }
line "start $(rss) MiB"
node leak-visit.js "${VISITS:-250000}" &
visitors=$!
while kill -0 $visitors 2>/dev/null; do line "memory $(rss) MiB"; sleep 1; done
line "memory $(rss) MiB"
node leak-watch.js >watched &
sleep 3
line "fork"
[ -n "${ALONE:-}" ] && set -- copy 0 || set -- $(mfork 1)
if [ "$1" = copy ]; then
    line "copy"
    from=$(now)
    kill -USR2 $server
    # The file is there at once and grows; the server answers again once it is written.
    sleep 1
    until node -e 'require("http").get({port:3000},()=>process.exit(0)).on("error",()=>process.exit(1))'; do sleep 0.2; done
    froze=$(($(now) - from))
    found=$(node --max-old-space-size=1500 leak-find.js Heap*.heapsnapshot)
    line "said $froze $found"
    [ -n "${ALONE:-}" ] && { ls -l Heap*; exit; }
    mfork say "$froze $found"
    mfork exit 0
fi
line "original $2"
line "ended $(mfork wait "$2")"
line "longest wait of a visitor here: $(awk '$2 > most { most = $2 } END { print most " ms of " NR }' watched)"
awk '{ print "w", $1, $2 }' watched
echo "leak is done"
sleep infinity
