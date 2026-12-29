#!/bin/bash
# umami.sh fork | umami.sh alone <0-3>: runs in a machine that has what the Dockerfile here makes.
# fork: starts the app once and makes four copies of the machine; each changes the overview page in its own way.
# alone: the same work without copies, a machine that starts the app itself and makes one of the changes.
line() { echo "@ $(date +%s%3N) $*"; }
line begin
. /umami/start
node /umami/page.js /tmp/before.png stay >/tmp/page.log 2>&1 &
work() {
    node /umami/versions.js "$1" || line "no change"
    echo /tmp/after.png >/tmp/changed
    until grep -q "picture\|Error" /tmp/page.log; do sleep 0.05; done
}
until grep -q "stays\|Error" /tmp/page.log; do sleep 0.05; done
if [ "$1" = alone ]; then
    work "$2"
    cat /tmp/page.log
    line done
    sleep infinity
fi
cat /tmp/page.log
sleep 55 # until it has written its cache and given its memory back, as it would have while someone reads
free -m | sed -n 2p
sync; echo 1 >/proc/sys/vm/drop_caches; sleep 20 # files it has read needn't be copied: they are on the disk
free -m | sed -n 2p
line fork
set -- $(mfork 4)
if [ "$1" = copy ]; then
    from=$(date +%s%3N)
    work "$2"
    # Asked for its picture from outside before it goes.
    echo "$from $(date +%s%3N) $(grep -o '[0-9]* different' /tmp/page.log | cut -d' ' -f1)" >/tmp/when
    until [ -e /tmp/taken ]; do sleep 0.1; done
    mfork say "$(cat /tmp/when)"
    mfork exit 0
fi
line "$@"
shift
for copy in "$@"; do line "ended $(mfork wait "$copy")"; done
line done
sleep infinity
