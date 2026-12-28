#!/bin/sh
# What the video shows, for real: run as the command of a machine made from busybox, with mfork in it, whose key lets it
# come to 32 machines. Its output is what a terminal in the machine would show.
say() { echo "\$ $*"; }
note="written at $(date +%T), only in memory"
sleep 2

say mfork 3
set -- $(mfork 3)
if [ "$1" = copy ]; then
    mfork say "copy $2: my note is '$note'"
    mfork exit 0
fi
echo "$*"
shift
sleep 1
for copy in "$@"; do
    say "mfork wait $copy"
    mfork wait "$copy"
done
sleep 2

say "mfork 1 31    # a copy that does nothing but copy itself"
set -- $(mfork 1 31)
if [ "$1" = copy ]; then
    while :; do mfork 2 >/dev/null 2>&1; done
fi
echo "$*"
bomb=$2
sleep 20
say mfork 1
mfork 1 2>&1
sleep 2
say "mfork kill $bomb"
mfork kill "$bomb"
say "mfork 3"
mfork 3
echo "that was it"
while :; do sleep 10; done
